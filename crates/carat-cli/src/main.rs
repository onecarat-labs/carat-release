//! carat.exe — the product entry point. The Runtime state lives where the Windows
//! known-folder API says; this entry has no argument, environment variable, setting
//! or mode that moves it.

fn main() -> std::process::ExitCode {
    carat_cli::run()
}
