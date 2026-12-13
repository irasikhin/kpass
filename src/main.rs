use std::io;

fn main() {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut input = io::stdin();
    let mut out = io::stdout();
    let mut errw = io::stderr();
    let code = kpass::cli::run(&argv, &mut input, &mut out, &mut errw);
    std::process::exit(code);
}
