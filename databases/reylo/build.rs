use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=users.sql");

    // Give the query macro the same schema as the in-memory pool.
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("users.db");
    if path.exists() {
        fs::remove_file(&path)?;
    }
    rusqlite::Connection::open(&path)?.execute_batch(include_str!("users.sql"))?;
    println!("cargo::rustc-env=DATABASE_URL=sqlite:{}", path.display());
    Ok(())
}
