mod host;

fn main() -> std::process::ExitCode {
    host::run(std::env::args_os().skip(1).collect())
}
