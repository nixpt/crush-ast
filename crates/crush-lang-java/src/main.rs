use anyhow::Result;
use clap::Parser as ClapParser;
use crush_walker_core::run_walker_binary;

#[derive(ClapParser)]
#[command(name = "crush_lang_java")]
struct Cli {
    input: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    run_walker_binary(
        crush_lang_java::JavaWalker {
            file_name: cli.input.clone(),
        },
        "java",
        &[".java"],
        &cli.input,
    )
}
