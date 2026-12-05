use super::{CliOptions, EntryRuntime};
use bm_sdk::{MemoryRuntime, MemoryTranscriptExportRequest};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

pub(super) fn run(args: &[String]) -> Result<String, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok("bm memory export-transcript --conversation-id ID --output FILE.jsonl|FILE.json [--channel CHANNEL] [--limit TURNS_PER_PAGE] [--store-sqlite DATABASE]".into());
    }
    let mut store_args = Vec::new();
    let mut conversation = None;
    let mut output = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag.as_str() {
            "--conversation-id" => conversation = Some(value.as_str()),
            "--output" => output = Some(PathBuf::from(value)),
            "--profile" | "--store-sqlite" | "--store-embedded" | "--agent" | "--owner"
            | "--channel" | "--chat" | "--chat-id" | "--limit" => {
                store_args.push(flag.clone());
                store_args.push(value.clone());
            }
            _ => return Err(format!("unknown transcript export option: {flag}")),
        }
    }
    let id = conversation
        .filter(|id| !id.trim().is_empty())
        .ok_or("--conversation-id is required")?;
    let output = output.ok_or("--output must name a new .json or .jsonl file")?;
    let options = CliOptions::parse(&store_args)?;
    let entry = EntryRuntime::open(options.entry_config()?).map_err(|e| e.to_string())?;
    let count = write_file(
        entry.runtime(),
        &options.channel,
        id,
        &output,
        options.limit,
    )?;
    Ok(serde_json::json!({"file":output,"turns":count}).to_string())
}

struct PendingFile(PathBuf);
impl Drop for PendingFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_file(
    runtime: &MemoryRuntime,
    channel: &str,
    id: &str,
    output: &Path,
    limit: usize,
) -> Result<u64, String> {
    let array = match output.extension().and_then(|ext| ext.to_str()) {
        Some("json") => true,
        Some("jsonl") => false,
        _ => return Err("use a .json or .jsonl output file".into()),
    };
    let parent = output.parent().ok_or("output requires a file name")?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let origin = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let name = parent.join(format!(
        ".bm-transcript-{}-{}.tmp",
        std::process::id(),
        origin.as_nanos()
    ));
    let file = options.open(&name).map_err(|e| e.to_string())?;
    let pending = PendingFile(name);
    let mut file = BufWriter::new(file);
    let io = |e: std::io::Error| e.to_string();
    if array {
        file.write_all(b"[\n").map_err(io)?;
    }
    let mut cursor = None;
    let mut count = 0;
    loop {
        let page = runtime
            .export_transcript(MemoryTranscriptExportRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: channel.into(),
                conversation_id: id.into(),
                limit,
                cursor,
            })
            .map_err(|e| e.to_string())?;
        for turn in page.slice.turns {
            if array && count > 0 {
                file.write_all(b",\n").map_err(io)?;
            }
            serde_json::to_writer(&mut file, &turn).map_err(|e| e.to_string())?;
            if !array {
                file.write_all(b"\n").map_err(io)?;
            }
            count += 1;
        }
        if !page.has_more {
            break;
        }
        cursor = Some(
            page.next_cursor
                .ok_or("export returned an incomplete page")?,
        );
    }
    if array {
        file.write_all(b"\n]\n").map_err(io)?;
    }
    file.flush().map_err(io)?;
    file.get_ref().sync_all().map_err(io)?;
    drop(file);
    fs::hard_link(&pending.0, output).map_err(io)?;
    Ok(count)
}
