use nika_aotd::app::{parse_args, run};
use nika_aotd::scx_dbus::default_control;
use nika_aotd::state::StateStore;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match parse_args(&args) {
        Ok(options) => {
            let mut control = default_control();
            let store = StateStore::default_store();
            match run(options, control.as_mut(), &store) {
                Ok(output) => {
                    print!("{output}");
                    0
                }
                Err(err) => {
                    eprintln!("nika-aotd: {err}");
                    1
                }
            }
        }
        Err(err) => {
            eprintln!("nika-aotd: {err}\nTry --help.");
            2
        }
    };
    std::process::exit(code);
}
