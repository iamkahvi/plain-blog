#![forbid(unsafe_code)]

use std::env;
use std::process;

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [command] if command == "source-hash" => {
            println!("{}", option_env!("BLOG_SOURCE_HASH").unwrap_or(""));
        }
        [command] if command == "build" => {
            let files = blog::build::build(".").unwrap_or_else(|error| fatal(&error));
            blog::build::write_site(".", &files).unwrap_or_else(|error| fatal(&error));
            eprintln!(
                "{} wrote {} files to dist/",
                chrono::Local::now().format("%Y/%m/%d %H:%M:%S"),
                files.len()
            );
        }
        [command] if command == "dev" => {
            blog::dev::load_dev_env(std::path::Path::new("."))
                .unwrap_or_else(|error| fatal(&error));
            match blog::dev::serve(".", "127.0.0.1:8080") {
                Ok(()) => fatal("<nil>"),
                Err(error) => fatal(&error),
            }
        }
        _ => fatal("usage: cargo run -- [build|dev]"),
    }
}

fn fatal(message: &str) -> ! {
    eprintln!(
        "{} {message}",
        chrono::Local::now().format("%Y/%m/%d %H:%M:%S")
    );
    process::exit(1);
}
