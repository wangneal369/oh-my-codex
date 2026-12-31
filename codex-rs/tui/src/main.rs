// Release builds exceed rustc's default query depth when laying out the async
// MessageProcessor::handle_initialized_client_request future.
#![recursion_limit = "256"]

use clap::Parser;
use omc_arg0::Arg0DispatchPaths;
use omc_arg0::arg0_dispatch_or_else;
use omc_config::LoaderOverrides;
use omc_tui::Cli;
use omc_tui::ExitReason;
use omc_tui::run_main;
use omc_utils_cli::CliConfigOverrides;
use std::io::Write;

#[derive(Parser, Debug)]
struct TopCli {
    #[clap(flatten)]
    config_overrides: CliConfigOverrides,

    #[clap(flatten)]
    inner: Cli,
}

fn main() -> anyhow::Result<()> {
    omc_build_info::initialize!();
    arg0_dispatch_or_else(|arg0_paths: Arg0DispatchPaths| async move {
        let top_cli = TopCli::parse();
        let mut inner = top_cli.inner;
        inner.shared.override_usage =
            omc_utils_cli::OverrideUsage::capture(&top_cli.config_overrides)
                .map_err(anyhow::Error::msg)?;
        inner
            .config_overrides
            .raw_overrides
            .splice(0..0, top_cli.config_overrides.raw_overrides);
        let exit_info = run_main(inner, arg0_paths, LoaderOverrides::default()).await?;
        let is_fatal = match &exit_info.exit_reason {
            ExitReason::Fatal(message) => {
                eprintln!("ERROR: {message}");
                true
            }
            ExitReason::UserRequested | ExitReason::TurnInterrupted => false,
        };

        exit_info.print_exit_messages();
        if is_fatal {
            std::io::stdout().flush()?;
            std::process::exit(1);
        }
        Ok(())
    })
}
