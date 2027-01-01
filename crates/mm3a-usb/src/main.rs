use std::ffi::OsString;

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let code = mm3a_usb::cli::run_from_args(&args);
    std::process::exit(code);
}
