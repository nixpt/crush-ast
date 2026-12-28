use anyhow::Result;
use clap::Parser as ClapParser;
use crush_walker_core::run_walker_binary;

#[derive(ClapParser)]
#[command(name = "crush_lang_kotlin")]
struct Cli {
    input: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    run_walker_binary(
        crush_lang_kotlin::KotlinWalker {
            file_name: cli.input.clone(),
        },
        "kotlin",
        &[".kt"],
        &cli.input,
    )
}
