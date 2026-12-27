//! fserver: a home file server for Windows. One executable with the web
//! interface inside; runs as a Windows service and is used from a browser
//! on the home network.

#[macro_use]
mod logger;
mod index;
mod mailbox;
mod access;
mod agent;
mod api;
mod assets;
mod auth;
mod db;
mod error;
mod files;
mod mdns;
mod server;
mod service;
mod state;
mod search;
mod translit;
mod tunnel;
mod types;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let elevated_child = args.iter().any(|a| a == "--elevated");

    let code = match command {
        "run" => {
            logger::init(true);
            server::run_console()
        }
        // Started by the Service Control Manager, not by hand.
        "service" => {
            logger::init(false);
            service::dispatch()
        }
        "install" => {
            logger::init(false);
            service::install(elevated_child)
        }
        "uninstall" => {
            logger::init(false);
            service::uninstall(elevated_child)
        }
        _ => {
            println!("{}", service::TEXT_HELP);
            0
        }
    };
    std::process::exit(code);
}
