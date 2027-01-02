mod cli;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

fn main() {
    let process_started = Instant::now();
    #[cfg(feature = "desktop")]
    snapflow::platform::fatal_alert::install_panic_hook();

    match catch_unwind(AssertUnwindSafe(|| cli::run(process_started))) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            cli::print_error(&error);
            #[cfg(feature = "desktop")]
            if snapflow::platform::fatal_alert::is_desktop_launch_active() {
                let shown = snapflow::platform::fatal_alert::report_fatal_error(
                    "startup_error",
                    &error.to_string(),
                );
                if shown {
                    std::process::exit(snapflow::platform::fatal_alert::EXIT_CODE_REPORTED);
                }
            }
            std::process::exit(1);
        }
        Err(payload) => {
            #[cfg(feature = "desktop")]
            {
                use snapflow::platform::fatal_alert;
                if fatal_alert::fatal_alert_already_shown() {
                    std::process::exit(fatal_alert::EXIT_CODE_REPORTED);
                }
                if fatal_alert::is_desktop_launch_active()
                    && !fatal_alert::main_panic_already_handled()
                {
                    let message = fatal_alert::extract_panic_payload(payload.as_ref());
                    if fatal_alert::report_fatal_error("panic", &message) {
                        std::process::exit(fatal_alert::EXIT_CODE_REPORTED);
                    }
                }
            }
            #[cfg(not(feature = "desktop"))]
            let _ = payload;
            std::process::exit(101);
        }
    }
}
