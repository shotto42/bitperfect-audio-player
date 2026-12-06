use std::{env, fs, path::PathBuf};

fn main() -> anyhow::Result<()> {
    let paths = env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    anyhow::ensure!(!paths.is_empty(), "Pass one or more .wat plugin sources");
    for path in paths {
        anyhow::ensure!(
            path.extension().is_some_and(|ext| ext == "wat"),
            "Expected a .wat file"
        );
        let output = path.with_extension("wasm");
        fs::write(&output, wat::parse_file(&path)?)?;
        println!("{}", output.display());
    }
    Ok(())
}
