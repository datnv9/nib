fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(nib_web::cli_main(args));
}
