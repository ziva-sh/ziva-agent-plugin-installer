mod cli;
mod gui;
mod installer;

use installer::protocol;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().map(String::as_str) == Some("__worker") {
        std::process::exit(protocol::run_args(&args[1..]) as i32);
    }

    match cli::parse(&args) {
        Ok(cli::Invocation::Cli(parsed)) => {
            std::process::exit(cli::run(&parsed) as i32);
        }
        Ok(cli::Invocation::Gui) => {
            hide_owned_console();
            std::process::exit(gui::app::run() as i32);
        }
        Err(failure) => {
            std::process::exit(cli::report_parse_failure(&args, failure) as i32);
        }
    }
}

fn hide_owned_console() {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetConsoleWindow() -> isize;
            fn GetConsoleProcessList(process_list: *mut u32, count: u32) -> u32;
            fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
            fn FreeConsole() -> i32;
        }
        const SW_HIDE: i32 = 0;
        unsafe {
            let hwnd = GetConsoleWindow();
            if hwnd == 0 {
                return;
            }
            let mut pids = [0u32; 2];
            if GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) <= 1 {
                ShowWindow(hwnd, SW_HIDE);
                FreeConsole();
            }
        }
    }
}
