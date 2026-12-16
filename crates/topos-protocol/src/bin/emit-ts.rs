use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use topos_protocol::contract::generate_typescript;

fn default_output_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("packages")
        .join("topos-ui")
        .join("src")
        .join("generated")
        .join("change-model.ts")
}

fn main() -> ExitCode {
    let mut check = false;
    let mut output: Option<PathBuf> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--out" => {
                let Some(path) = args.next() else {
                    eprintln!("emit-ts: --out requires a path");
                    return ExitCode::FAILURE;
                };
                output = Some(PathBuf::from(path));
            }
            other => {
                eprintln!("emit-ts: unknown argument '{other}'");
                return ExitCode::FAILURE;
            }
        }
    }

    let path = output.unwrap_or_else(default_output_path);
    let generated = match generate_typescript() {
        Ok(generated) => generated,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    if check {
        let committed = match fs::read_to_string(&path) {
            Ok(committed) => committed,
            Err(err) => {
                eprintln!(
                    "emit-ts: failed to read committed contract at {}: {err}",
                    path.display()
                );
                return ExitCode::FAILURE;
            }
        };
        if committed != generated {
            eprintln!(
                "emit-ts: change-model TypeScript contract at {} is out of date; run `npm run contract:gen`.",
                path.display()
            );
            return ExitCode::FAILURE;
        }
        println!(
            "emit-ts: change-model TypeScript contract at {} is up to date.",
            path.display()
        );
        return ExitCode::SUCCESS;
    }

    if let Some(parent) = path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!(
            "emit-ts: failed to create output directory {}: {err}",
            parent.display()
        );
        return ExitCode::FAILURE;
    }
    if let Err(err) = fs::write(&path, generated) {
        eprintln!(
            "emit-ts: failed to write contract at {}: {err}",
            path.display()
        );
        return ExitCode::FAILURE;
    }
    println!(
        "emit-ts: wrote change-model TypeScript contract to {}",
        path.display()
    );
    ExitCode::SUCCESS
}
