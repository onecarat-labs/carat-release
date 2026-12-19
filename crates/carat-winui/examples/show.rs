//! Opens one real dialog for manual inspection and screenshots.
//!
//! `cargo run -p carat-winui --example show -- approval|approval-op|approval-hostile|message|message-long|ask|confirm|select|notify [timeout-seconds] [--dpi-aware]`

use std::time::Duration;

use carat_winui::{ApprovalItem, ApprovalRequest, ProgramLabel};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = args.get(1).map(String::as_str).unwrap_or("");
    let timeout = Duration::from_secs(args.get(2).and_then(|s| s.parse().ok()).unwrap_or(120));
    let program = ProgramLabel {
        id: "com.example.monthly-report".into(),
        version: "1.2.0".into(),
        publisher: Some("Example 株式会社".into()),
    };
    if args.iter().any(|a| a == "--dpi-aware") {
        // Lets the layout be inspected as a per-monitor DPI-aware host would show it.
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
    }
    println!("interactive_desktop_available = {}", carat_winui::interactive_desktop_available());

    // The dialogs are meant to run on a non-main thread, as in the Runtime.
    let kind = kind.to_string();
    let worker = std::thread::spawn(move || match kind.as_str() {
        "message" => println!(
            "{:?}",
            carat_winui::message(&program, "月次レポート", "集計が終わりました。\n出力: reports/2026-11.xlsx", timeout)
        ),
        "message-long" => {
            let text = "とても長いメッセージです。".repeat(300);
            println!("{:?}", carat_winui::message(&program, "月次レポート", &text, timeout));
        }
        "ask" => println!(
            "{:?}",
            carat_winui::ask(&program, "月次レポート", "対象の支店名を入力してください。", "東京", timeout)
        ),
        "confirm" => println!(
            "{:?}",
            carat_winui::confirm(&program, "月次レポート", "先月分も再集計しますか？", false, timeout)
        ),
        "select" => {
            let options: Vec<String> = ["東京", "大阪", "名古屋", "福岡"].iter().map(|s| s.to_string()).collect();
            println!("{:?}", carat_winui::select(&program, "月次レポート", "支店を選んでください。", &options, timeout));
        }
        "approval" | "approval-op" | "approval-hostile" => {
            let mut request = ApprovalRequest {
                program,
                program_hash: "9f2c41d07ab3".into(),
                summary: "このプログラムがファイルの書き込みと削除の許可を求めています。".into(),
                operation: None,
                items: vec![
                    ApprovalItem {
                        capability: "fs.write".into(),
                        description: "ファイルを書き込む".into(),
                        scope: "C:\\Users\\me\\Documents\\reports".into(),
                    },
                    ApprovalItem {
                        capability: "fs.delete".into(),
                        description: "ファイルを削除する".into(),
                        scope: "C:\\Users\\me\\Documents\\reports\\old".into(),
                    },
                ],
                allow_once: true,
                allow_session: true,
                allow_remember: true,
                remember_label: None,
                timeout,
            };
            if kind == "approval-op" {
                request.summary = "このプログラムがファイルを完全に削除しようとしています。".into();
                request.operation = Some("FILE.DELETE(\"reports/old.csv\", permanent=True)".into());
                request.items.truncate(1);
                request.allow_session = false;
                request.allow_remember = false;
            }
            if kind == "approval-hostile" {
                request.program.id = "x\n".repeat(3000);
                request.summary = format!("許可してください\r\n\r\n[許可] [拒否]\n{}", "あ".repeat(5000));
                request.operation = Some("A".repeat(5000));
                request.items = (0..200)
                    .map(|i| ApprovalItem {
                        capability: format!("cap.{i}\n\n\n"),
                        description: "説明".repeat(1000),
                        scope: "C:\\".repeat(2000),
                    })
                    .collect();
            }
            println!("{:?}", carat_winui::approval(&request));
        }
        "notify" => {
            let result = carat_winui::notify(&program, "月次レポート", "集計が終わりました。");
            println!("notify -> {result:?}");
            for _ in 0..10 {
                std::thread::sleep(Duration::from_secs(1));
                println!("{:?}", carat_winui::notify_stats());
            }
            carat_winui::notify_shutdown(Duration::from_secs(0));
            println!("after shutdown: {:?}", carat_winui::notify_stats());
        }
        _ => {
            eprintln!("usage: show approval|approval-op|approval-hostile|message|message-long|ask|confirm|select|notify [timeout-seconds]");
            std::process::exit(2);
        }
    });
    let _ = worker.join();
}
