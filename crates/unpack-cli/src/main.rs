//! The standalone `unpack` binary. Everything lives in the library so the
//! `etudes` multi-call binary runs the very same code.

fn main() -> std::process::ExitCode {
    unpack_cli::run_cli(std::env::args_os().skip(1).collect())
}
