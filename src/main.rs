use std::env;
use std::process;

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [command] if command == "source-hash" => println!(),
        [command] if command == "build" || command == "dev" => {
            fatal(&format!("{} is not implemented", command.to_string_lossy()));
        }
        _ => fatal("usage: go run . [build|dev]"),
    }
}

fn fatal(message: &str) -> ! {
    eprintln!(
        "{} {message}",
        chrono::Local::now().format("%Y/%m/%d %H:%M:%S")
    );
    process::exit(1);
}
