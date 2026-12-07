//! `rmapi`, a command line over the crate

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line reports on its standard streams"
)]

mod account;
mod pages;
mod render;
mod stroke;

use clap::{Parser, Subcommand};
use rmapi::RegisterOptions;
use rmapi::{Client, ClientOptions, ConnectCode, DeviceToken};
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

type Outcome = Result<(), Box<dyn Error>>;

/// Poke at a reMarkable cloud account
#[derive(Debug, Parser)]
#[command(
    version,
    after_help = "\
The device token comes from RMAPI_DEVICE_TOKEN, or else from \
$XDG_CONFIG_HOME/rmapi/device-token (~/.config/rmapi/device-token). \
Set RMAPI_TRACE to print each request and its status to stderr."
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print a device token for a one-time code
    Register {
        #[arg(
            help = "The eight-letter code from https://my.remarkable.com/device/desktop/connect"
        )]
        code: String,
    },
    #[command(flatten)]
    Account(AccountCommand),
}

#[derive(Debug, Subcommand)]
enum AccountCommand {
    /// List every item: id, kind, name
    Ls,
    /// List a document's pages, marking those with ink
    Pages {
        /// The document's name or id
        item: String,
    },
    /// Save a page's .rm file
    GetPage {
        /// The document's name or id
        item: String,
        /// The page's id, or its position counting from 1
        page: String,
        /// Where to save it
        file: PathBuf,
    },
    /// Replace a page's .rm file
    PutPage {
        /// The document's name or id
        item: String,
        /// The page's id, or its position counting from 1
        page: String,
        /// The .rm file to upload
        file: PathBuf,
    },
    /// Draw a page's ink as an svg, blank paper behind it
    Render {
        /// The document's name or id
        item: String,
        /// The page's id, or its position counting from 1
        page: String,
        /// Where to save the svg
        file: PathBuf,
    },
    /// Draw a red zigzag at the top of a page, saving the old page in the current
    /// directory first
    AddStroke {
        /// The document's name or id
        item: String,
        /// The page's id, or its position counting from 1; the last page opened if left out
        page: Option<String>,
        /// The tablet's model number, such as RM110, for a page with nothing drawn on it
        #[arg(long)]
        model: Option<String>,
    },
}

/// the options of the command line's client, named so its device id is its own
fn client_options() -> ClientOptions {
    ClientOptions {
        name: "rmapi-cli".into(),
        ..ClientOptions::default()
    }
}

async fn run(command: Command) -> Outcome {
    match command {
        Command::Register { code } => {
            let native = account::native();
            let code = ConnectCode::parse(&code)?;
            let token = DeviceToken::register(
                &native,
                code,
                &client_options(),
                &RegisterOptions::default(),
            )
            .await?;
            println!("{}", token.as_str());
            Ok(())
        }
        Command::Account(command) => {
            let api = Client::new(
                account::native(),
                &account::device_token()?,
                &client_options(),
            );
            match command {
                AccountCommand::Ls => pages::list(&api).await,
                AccountCommand::Pages { item } => pages::pages(&api, &item).await,
                AccountCommand::GetPage { item, page, file } => {
                    pages::get_page(&api, &item, &page, &file).await
                }
                AccountCommand::PutPage { item, page, file } => {
                    pages::put_page(&api, &item, &page, &file).await
                }
                AccountCommand::Render { item, page, file } => {
                    render::render(&api, &item, &page, &file).await
                }
                AccountCommand::AddStroke { item, page, model } => {
                    stroke::add_stroke(&api, &item, page.as_deref(), model.as_deref()).await
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    match run(args.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let causes = std::iter::successors(Some(&*error), |&error| error.source());
            let report: Vec<String> = causes.map(ToString::to_string).collect();
            eprintln!("{}", report.join(": "));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Args;
    use clap::CommandFactory as _;

    #[test]
    fn the_arguments_are_consistent() {
        Args::command().debug_assert();
    }

    #[test]
    fn every_command_is_listed() {
        let command = Args::command();
        let names: Vec<&str> = command
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        assert_eq!(
            names,
            [
                "register",
                "ls",
                "pages",
                "get-page",
                "put-page",
                "render",
                "add-stroke"
            ]
        );
        let add_stroke = command.find_subcommand("add-stroke").unwrap();
        let model = add_stroke
            .get_arguments()
            .find(|argument| argument.get_id() == "model")
            .unwrap();
        assert_eq!(
            model.get_help().unwrap().to_string(),
            "The tablet's model number, such as RM110, for a page with nothing drawn on it"
        );
    }
}
