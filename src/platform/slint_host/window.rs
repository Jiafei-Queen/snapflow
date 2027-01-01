//! 普通 Slint 窗口宿主（对话框、控制台、翻译窗），共享每线程 `SlintWindowRuntime`。

use crate::platform::contract::{AppWindowHost, PresentationKind, WindowError, WindowGeometry};

use super::runtime::SlintWindowRuntime;

pub struct SlintAppWindowHost {
    runtime: SlintWindowRuntime,
}

impl SlintAppWindowHost {
    pub fn new() -> Self {
        Self {
            runtime: SlintWindowRuntime::current(),
        }
    }

    #[cfg(test)]
    pub(crate) fn runtime(&self) -> &SlintWindowRuntime {
        &self.runtime
    }
}

impl Default for SlintAppWindowHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AppWindowHost for SlintAppWindowHost {
    fn set_geometry(&mut self, window: &slint::Window, geometry: WindowGeometry) {
        self.runtime.set_window_geometry(window, geometry);
    }

    fn queue_presentation(
        &mut self,
        window: &slint::Window,
        kind: PresentationKind,
        geometry: Option<WindowGeometry>,
        on_presented: Box<dyn FnOnce()>,
    ) -> Result<(), WindowError> {
        self.runtime
            .queue_presentation(window, kind, geometry, move |result| match result {
                Ok(()) => on_presented(),
                Err(error) => eprintln!("Failed to complete window presentation: {error}"),
            })
    }

    fn focus(&mut self, window: &slint::Window) -> Result<(), WindowError> {
        self.runtime.focus_window(window)
    }

    fn begin_drag(&mut self, window: &slint::Window) -> Result<(), WindowError> {
        self.runtime.begin_window_drag(window)
    }

    fn restore_previous_app(&mut self) {
        self.runtime.restore_previous_app();
    }

    fn cancel_queued_presentation(&mut self) {
        self.runtime.cancel_queued_presentation();
    }

    fn prepare_hide_own_windows(&mut self) -> Result<(), WindowError> {
        self.runtime.prepare_hide_own_windows()
    }

    fn sync_hidden_windows(&mut self) -> Result<(), WindowError> {
        self.runtime.sync_hidden_windows()
    }

    fn set_activation_token(&mut self, token: Option<String>) {
        self.runtime.set_activation_token(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_window_host_shares_thread_window_runtime() {
        let host = SlintAppWindowHost::new();
        let runtime = SlintWindowRuntime::current();
        assert!(host.runtime().shares_state_with(&runtime));
    }
}
