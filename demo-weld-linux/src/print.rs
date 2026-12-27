use std::{path::Path, process::Command};

use welding::{CefSurfaceProducer, NavigationEvent, PrintLayout, PrintPaper};

pub fn enabled() -> bool {
    std::env::var_os("WELD_PRINT").is_some() || std::env::var_os("WELD_PRINT_SPOOL").is_some()
}

pub fn answer<P: CefSurfaceProducer + ?Sized>(producer: &mut P, event: &NavigationEvent) {
    let spooler = std::env::var("WELD_PRINT_SPOOL").ok();
    let hold = std::env::var("WELD_PRINT_HOLD").unwrap_or_default();
    let result = match event {
        NavigationEvent::PrintRequested { id, has_selection } => {
            eprintln!("weld demo: print #{id} requested, selection={has_selection}");
            if !enabled() || hold == "dialog" {
                return;
            }
            if spooler.is_some() {
                layout_from_env().map_or_else(
                    || Err("WELD_PRINT_LAYOUT is not understood".to_string()),
                    |layout| {
                        producer
                            .continue_print(*id, &layout)
                            .map_err(|e| e.to_string())
                    },
                )
            } else {
                producer.cancel_print(*id).map_err(|e| e.to_string())
            }
        },
        NavigationEvent::PrintJobReady { id, title, pdf } => {
            if hold == "job" {
                return;
            }
            let spooled = spool(spooler.as_deref().unwrap_or_default(), pdf);
            if spooled.is_ok() {
                eprintln!("weld demo: print #{id} spooled {title:?}");
            }
            let finished = producer.finish_print(*id).map_err(|e| e.to_string());
            spooled.and(finished)
        },
        NavigationEvent::PrintEnded { id } => {
            eprintln!("weld demo: print #{id} ended");
            Ok(())
        },
        _ => return,
    };
    if let Err(error) = result {
        eprintln!("weld demo: print failed: {error}");
    }
}

fn spool(command: &str, pdf: &Path) -> Result<(), String> {
    let mut words = command.split_whitespace();
    let program = words.next().ok_or("WELD_PRINT_SPOOL is empty")?;
    let status = Command::new(program)
        .args(words)
        .arg(pdf)
        .status()
        .map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program}: {status}"))
    }
}

fn layout_from_env() -> Option<PrintLayout> {
    parse_layout(&std::env::var("WELD_PRINT_LAYOUT").unwrap_or_default())
}

fn parse_layout(spec: &str) -> Option<PrintLayout> {
    let mut layout = PrintLayout::default();
    for word in spec.split_whitespace() {
        match word {
            "a4" => layout.paper = PrintPaper::A4,
            "letter" => layout.paper = PrintPaper::LETTER,
            "landscape" => layout.landscape = true,
            "selection" => layout.selection_only = true,
            _ => {
                let (first, last) = word.strip_prefix("pages=")?.split_once('-')?;
                layout
                    .page_ranges
                    .push((first.parse().ok()?, last.parse().ok()?));
            },
        }
    }
    Some(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_parse_or_are_refused() {
        assert_eq!(parse_layout(""), Some(PrintLayout::default()));
        assert_eq!(
            parse_layout("a4 landscape pages=2-3"),
            Some(PrintLayout {
                paper: PrintPaper::A4,
                landscape: true,
                page_ranges: vec![(2, 3)],
                ..Default::default()
            })
        );
        assert_eq!(parse_layout("a5"), None);
    }
}
