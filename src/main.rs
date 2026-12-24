fn main() {
    if let Err(err) = ghelper::cli::run() {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}
