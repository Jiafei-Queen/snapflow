//! 模型加载与驻留释放策略、运行态及空闲计时状态机。

use std::num::NonZeroU64;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// 默认空闲驻留释放时长（5 分钟）。
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;

/// 应用常驻启动时的模型加载策略。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StartupLoadPolicy {
    /// 首次使用时再加载。
    #[default]
    Lazy,
    /// 常驻模式启动时在后台预加载。
    Eager,
}

/// 模型加载后的驻留与释放策略。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RetentionPolicy {
    /// 加载后一直常驻内存，直到切换模型、修改设备/线程或显式释放。
    #[default]
    Always,
    /// 空闲超过指定时长后自动释放。
    Idle,
    /// 每次推理任务完成后立即释放。
    Immediate,
}

fn default_idle_timeout() -> NonZeroU64 {
    NonZeroU64::new(DEFAULT_IDLE_TIMEOUT_SECS).expect("default idle timeout is non-zero")
}

/// 单个模型域（OCR 或翻译）的加载与释放策略配置。
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ModelLifecycleConfig {
    pub load: StartupLoadPolicy,
    pub retention: RetentionPolicy,
    pub idle_timeout_secs: NonZeroU64,
}

impl Default for ModelLifecycleConfig {
    fn default() -> Self {
        Self {
            load: StartupLoadPolicy::default(),
            retention: RetentionPolicy::default(),
            idle_timeout_secs: default_idle_timeout(),
        }
    }
}

impl ModelLifecycleConfig {
    pub fn idle_timeout(self) -> Duration {
        Duration::from_secs(self.idle_timeout_secs.get())
    }
}

/// 工作线程中模型的实时内存驻留状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ModelRuntimeState {
    #[default]
    Unloaded,
    Loading,
    Loaded {
        label: String,
    },
    Failed {
        message: String,
    },
}

/// 工作线程内的空闲释放计时状态机。
///
/// 仅在工作线程内部串行访问，无需锁或额外定时器线程。
#[derive(Clone, Debug)]
pub struct IdleTracker {
    policy: ModelLifecycleConfig,
    last_activity: Option<Instant>,
}

impl IdleTracker {
    pub fn new(policy: ModelLifecycleConfig) -> Self {
        Self {
            policy,
            last_activity: None,
        }
    }

    /// 预加载或手动加载完成后记录最近活跃时刻。
    pub fn on_loaded(&mut self, now: Instant) {
        self.last_activity = Some(now);
    }

    /// 会话已释放，清除活跃时刻。
    pub fn on_unloaded(&mut self) {
        self.last_activity = None;
    }

    /// 推理任务结束后更新状态；返回 `true` 表示策略要求立即释放会话。
    pub fn after_job(&mut self, loaded: bool, now: Instant) -> bool {
        if !loaded {
            self.last_activity = None;
            return false;
        }
        match self.policy.retention {
            RetentionPolicy::Immediate => {
                self.last_activity = None;
                true
            }
            RetentionPolicy::Always | RetentionPolicy::Idle => {
                self.last_activity = Some(now);
                false
            }
        }
    }

    /// 更新运行中的策略；若当前已有已加载会话且新策略要求立即释放（切为
    /// `Immediate` 或已超过新的 `Idle` 时长），返回 `true`。
    pub fn update_policy(
        &mut self,
        next: ModelLifecycleConfig,
        loaded: bool,
        now: Instant,
    ) -> bool {
        self.policy = next;
        if !loaded {
            self.last_activity = None;
            return false;
        }
        let last = *self.last_activity.get_or_insert(now);
        match next.retention {
            RetentionPolicy::Always => false,
            RetentionPolicy::Immediate => {
                self.last_activity = None;
                true
            }
            RetentionPolicy::Idle => {
                if now.saturating_duration_since(last) >= next.idle_timeout() {
                    self.last_activity = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// 计算下一次阻塞等待消息前的超时时间；`None` 表示无需超时（可无限阻塞 `recv()`）。
    pub fn wait_timeout(&self, loaded: bool, now: Instant) -> Option<Duration> {
        if !loaded {
            return None;
        }
        match self.policy.retention {
            RetentionPolicy::Always | RetentionPolicy::Immediate => None,
            RetentionPolicy::Idle => {
                let last = self.last_activity.unwrap_or(now);
                let deadline = last + self.policy.idle_timeout();
                Some(deadline.saturating_duration_since(now))
            }
        }
    }
}

/// 工作线程等待下一条消息的结果。
pub enum RecvOutcome<T> {
    Message(T),
    IdleTimeout,
    Disconnected,
}

/// 按空闲超时策略从通道接收下一条消息；无超时时直接阻塞，零额外唤醒。
pub fn recv_with_idle_timeout<T>(
    receiver: &Receiver<T>,
    timeout: Option<Duration>,
) -> RecvOutcome<T> {
    match timeout {
        None => match receiver.recv() {
            Ok(message) => RecvOutcome::Message(message),
            Err(_) => RecvOutcome::Disconnected,
        },
        Some(wait) => match receiver.recv_timeout(wait) {
            Ok(message) => RecvOutcome::Message(message),
            Err(RecvTimeoutError::Timeout) => RecvOutcome::IdleTimeout,
            Err(RecvTimeoutError::Disconnected) => RecvOutcome::Disconnected,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_config(secs: u64) -> ModelLifecycleConfig {
        ModelLifecycleConfig {
            load: StartupLoadPolicy::Lazy,
            retention: RetentionPolicy::Idle,
            idle_timeout_secs: NonZeroU64::new(secs).unwrap(),
        }
    }

    #[test]
    fn tracker_unloads_immediately_after_job_when_immediate() {
        let now = Instant::now();
        let mut tracker = IdleTracker::new(ModelLifecycleConfig {
            retention: RetentionPolicy::Immediate,
            ..Default::default()
        });
        tracker.on_loaded(now);
        assert_eq!(tracker.wait_timeout(true, now), None);
        assert!(tracker.after_job(true, now + Duration::from_secs(1)));
        assert_eq!(
            tracker.wait_timeout(false, now + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn tracker_computes_remaining_idle_timeout_and_resets_on_job() {
        let t0 = Instant::now();
        let mut tracker = IdleTracker::new(idle_config(60));
        assert_eq!(tracker.wait_timeout(false, t0), None);

        tracker.on_loaded(t0);
        assert_eq!(
            tracker.wait_timeout(true, t0 + Duration::from_secs(20)),
            Some(Duration::from_secs(40))
        );

        assert!(!tracker.after_job(true, t0 + Duration::from_secs(50)));
        assert_eq!(
            tracker.wait_timeout(true, t0 + Duration::from_secs(60)),
            Some(Duration::from_secs(50))
        );
        assert_eq!(
            tracker.wait_timeout(true, t0 + Duration::from_secs(115)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn tracker_policy_update_triggers_immediate_or_expired_unload() {
        let t0 = Instant::now();
        let mut tracker = IdleTracker::new(ModelLifecycleConfig::default());
        tracker.on_loaded(t0);

        // 切到空闲 10s，但已经空闲 15s：立即释放。
        assert!(tracker.update_policy(idle_config(10), true, t0 + Duration::from_secs(15)));

        // 重新加载后切到空闲 60s（已空闲 10s）：剩余 50s，不立即释放。
        tracker.on_loaded(t0);
        assert!(!tracker.update_policy(idle_config(60), true, t0 + Duration::from_secs(10)));
        assert_eq!(
            tracker.wait_timeout(true, t0 + Duration::from_secs(10)),
            Some(Duration::from_secs(50))
        );

        // 切回 Always：取消等待超时。
        assert!(!tracker.update_policy(
            ModelLifecycleConfig::default(),
            true,
            t0 + Duration::from_secs(20)
        ));
        assert_eq!(
            tracker.wait_timeout(true, t0 + Duration::from_secs(20)),
            None
        );

        // 切到 Immediate 且已加载：立即释放。
        assert!(tracker.update_policy(
            ModelLifecycleConfig {
                retention: RetentionPolicy::Immediate,
                ..Default::default()
            },
            true,
            t0 + Duration::from_secs(25)
        ));
    }

    #[test]
    fn recv_with_idle_timeout_reports_message_timeout_and_disconnect() {
        let (tx, rx) = std::sync::mpsc::channel::<u32>();
        assert!(matches!(
            recv_with_idle_timeout(&rx, Some(Duration::from_millis(15))),
            RecvOutcome::IdleTimeout
        ));

        tx.send(42).unwrap();
        assert!(matches!(
            recv_with_idle_timeout(&rx, Some(Duration::from_millis(50))),
            RecvOutcome::Message(42)
        ));

        drop(tx);
        assert!(matches!(
            recv_with_idle_timeout(&rx, None),
            RecvOutcome::Disconnected
        ));
    }
}
