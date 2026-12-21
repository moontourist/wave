//! Command-line splitting and background execution helpers for startup commands.

use tracing::{error, trace};

/// Splits a shell-style command string into an executable and argument list,
/// honoring single and double quotes and backslash escapes inside quotes.
#[must_use]
pub fn parse_command(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current_part = String::new();
    // `Some(q)` = inside a `q`-delimited quote group; only the matching `q`
    // closes it. A different quote char inside the group is a literal, so a
    // double-quoted phrase keeps inner spaces and apostrophes intact.
    let mut quote_char: Option<char> = None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' if quote_char.is_none() || quote_char == Some(ch) => {
                quote_char = if quote_char.is_none() { Some(ch) } else { None };
            }
            ' ' | '\t' if quote_char.is_none() => {
                if !current_part.is_empty() {
                    parts.push(current_part.clone());
                    current_part.clear();
                }
            }
            '\\' if quote_char.is_some() => {
                if let Some(next_ch) = chars.next() {
                    match next_ch {
                        'n' => current_part.push('\n'),
                        't' => current_part.push('\t'),
                        'r' => current_part.push('\r'),
                        '\\' => current_part.push('\\'),
                        '\'' => current_part.push('\''),
                        '"' => current_part.push('"'),
                        _ => {
                            current_part.push('\\');
                            current_part.push(next_ch);
                        }
                    }
                } else {
                    current_part.push('\\');
                }
            }
            _ => {
                current_part.push(ch);
            }
        }
    }

    if !current_part.is_empty() {
        parts.push(current_part);
    }

    parts
}

/// Spawns each configured startup command on a detached background thread.
pub fn execute_startup_commands(commands: &[String]) {
    if commands.is_empty() {
        return;
    }

    trace!("Executing {} startup commands", commands.len());

    for (i, command) in commands.iter().enumerate() {
        trace!("Executing startup command {}: {}", i + 1, command);

        let parts = parse_command(command);
        let Some((cmd, args)) = parts.split_first() else {
            error!("Empty startup command at index {}", i);
            continue;
        };

        let cmd_owned = cmd.clone();
        let args_owned: Vec<String> = args.to_vec();
        let command_str = command.clone();

        std::thread::spawn(move || {
            let output = std::process::Command::new(&cmd_owned).args(&args_owned).output();

            match output {
                Ok(output) => {
                    if output.status.success() {
                        trace!("Startup command completed successfully: {}", command_str);
                    } else {
                        error!(
                            "Startup command failed with status {}: {}",
                            output.status, command_str
                        );
                        if !output.stderr.is_empty() {
                            error!("stderr: {}", String::from_utf8_lossy(&output.stderr));
                        }
                    }
                }
                Err(e) => {
                    error!("Failed to execute startup command '{}': {}", command_str, e);
                }
            }
        });
    }
}
