//! Manual smoke helper for desktop control:
//!   cargo run -p ide-desktop --example desktop_smoke -- list
//!   cargo run -p ide-desktop --example desktop_smoke -- read notepad --shot
//!   cargo run -p ide-desktop --example desktop_smoke -- click notepad "Save"
//!   cargo run -p ide-desktop --example desktop_smoke -- init 8

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("list");
    match command {
        "list" => {
            let windows = ide_desktop::windows()?;
            for window in &windows {
                println!(
                    "0x{:08X}  {:?}  {:?}  rect=({},{} {}x{}){}",
                    window.hwnd as usize,
                    window.process,
                    window.title,
                    window.rect.x,
                    window.rect.y,
                    window.rect.w,
                    window.rect.h,
                    if window.minimized { " [minimized]" } else { "" }
                );
            }
        }
        "init" => {
            ide_desktop::init();
            let seconds: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
            println!(
                "desktop control armed={}; holding overlay for {seconds}s",
                ide_desktop::is_armed()
            );
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            println!("armed={}", ide_desktop::is_armed());
        }
        "read" => {
            ide_desktop::init();
            let program = args.get(1).map(String::as_str);
            let want_screenshot = args.iter().any(|a| a == "--shot");
            let output = ide_desktop::read(program, want_screenshot)?;
            println!("{}", output.text);
            if let Some(image) = output.screenshot {
                println!(
                    "[screenshot {} base64 chars, caption: {}]",
                    image.data.len(),
                    image.caption
                );
                if let Some(path) = args
                    .iter()
                    .position(|a| a == "--save")
                    .and_then(|i| args.get(i + 1))
                {
                    use base64::Engine;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(&image.data)
                        .map_err(|err| err.to_string())?;
                    std::fs::write(path, bytes).map_err(|err| err.to_string())?;
                    println!("[saved {path}]");
                }
            }
        }
        "click" => {
            ide_desktop::init();
            let request = ide_desktop::ClickRequest {
                program: args.get(1).cloned(),
                name: args.get(2).cloned(),
                foreground: args.iter().any(|a| a == "--fg"),
                ..Default::default()
            };
            println!("{}", ide_desktop::click(request)?);
            // Keep the overlay alive briefly so the cursor ring is visible.
            std::thread::sleep(std::time::Duration::from_millis(900));
        }
        "hold" => {
            ide_desktop::init();
            let program = args.get(1).map(String::as_str);
            let seconds: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
            let output = ide_desktop::read(program, false)?;
            println!(
                "highlighting {} window(s) for {seconds}s; armed={}",
                output.windows.len(),
                ide_desktop::is_armed()
            );
            std::thread::sleep(std::time::Duration::from_secs(seconds));
        }
        other => println!("unknown command {other:?}; try list|init|read|click"),
    }
    Ok(())
}
