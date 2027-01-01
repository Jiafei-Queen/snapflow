//! KDE 锁屏状态查询：ScreenShot2 在 KWin 6.7.4 锁屏时仍成功但返回黑帧，
//! 采集前通过会话总线 `org.freedesktop.ScreenSaver.GetActive` 拒绝锁屏期间采集。

use std::time::Duration;

use zbus::blocking::{Connection, Proxy};

use crate::platform::linux::diag;
use crate::platform::linux::kwin::KWinError;

const SCREENSAVER_BUS: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_PATH: &str = "/ScreenSaver";
const SCREENSAVER_IFACE: &str = "org.freedesktop.ScreenSaver";
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) struct ScreenLockProbe {
    connection: Option<Connection>,
    unavailable_logged: bool,
}

impl ScreenLockProbe {
    pub(crate) fn new() -> Self {
        Self {
            connection: None,
            unavailable_logged: false,
        }
    }

    pub(crate) fn is_locked(&mut self) -> bool {
        match self.query() {
            Ok(locked) => locked,
            Err(error) => {
                if !self.unavailable_logged {
                    self.unavailable_logged = true;
                    diag::log_info(
                        "kde",
                        &format!("screen lock state unavailable ({error}); allowing capture"),
                    );
                }
                false
            }
        }
    }

    fn query(&mut self) -> Result<bool, KWinError> {
        if self.connection.is_none() {
            let connection = zbus::blocking::connection::Builder::session()
                .map_err(|error| KWinError::unavailable(format!("session D-Bus builder: {error}")))?
                .method_timeout(PROBE_TIMEOUT)
                .build()
                .map_err(|error| {
                    KWinError::unavailable(format!("session D-Bus connection: {error}"))
                })?;
            self.connection = Some(connection);
        }
        let connection = self.connection.as_ref().expect("lock probe connection");
        let proxy = Proxy::new(
            connection,
            SCREENSAVER_BUS,
            SCREENSAVER_PATH,
            SCREENSAVER_IFACE,
        )
        .map_err(|error| KWinError::unavailable(format!("ScreenSaver proxy: {error}")))?;
        let reply = proxy
            .call_method("GetActive", &())
            .map_err(|error| KWinError::unavailable(format!("ScreenSaver.GetActive: {error}")))?;
        let active: bool = reply
            .body()
            .deserialize()
            .map_err(|error| KWinError::failed(format!("ScreenSaver.GetActive reply: {error}")))?;
        Ok(active)
    }
}
