//! Bounded `BMSCOPE\x02` framed streaming wire format.
//! Every frame carries a SHA-256 digest, and the 56-byte footer authenticates order,
//! frame count, payload bytes, event count, and cumulative SHA-256.

use std::io::{self, Read, Write};

use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use super::types::{
    verify_archive_closure, ArchiveBlobRow, ArchiveDataRow, ArchiveJsonRow,
    CleanArchiveStreamReport, CleanScopedArchive, VerifiedArchiveEnvelopeV1,
    ARCHIVE_ENVELOPE_SCHEMA_ID, ARCHIVE_ENVELOPE_SCHEMA_VERSION,
};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;

const MAGIC: &[u8; 8] = b"BMSCOPE\x02";
const CONTROL_MORE: u8 = 1;
const CONTROL_END: u8 = 2;
const EVENT_MORE: u8 = 3;
const EVENT_END: u8 = 4;
const DOCUMENTS_START: u8 = 5;
const DOC_MORE: u8 = 6;
const DOC_END: u8 = 7;
const BLOB_ADDRESS: u8 = 8;
const BLOB_MORE: u8 = 9;
const BLOB_END: u8 = 10;
const FOOTER: u8 = 255;
pub(super) const CHUNK: usize = 64 * 1024;
const WIRE_STAGE: &str = "memory_space_archive_wire";

fn io_err(error: std::io::Error) -> Error {
    Error::io(WIRE_STAGE, error)
}

fn invalid(reason: &'static str) -> Error {
    Error::config_code(WIRE_STAGE, reason)
}

#[derive(Default)]
struct Totals {
    hash: Sha256,
    frames: u64,
    payload: u64,
    events: u64,
}

impl Totals {
    fn new() -> Self {
        let mut total = Self::default();
        total.hash.update(MAGIC);
        total
    }

    fn account(&mut self, kind: u8, length: u32, digest: &[u8]) -> Result<()> {
        self.hash.update([kind]);
        self.hash.update(length.to_be_bytes());
        self.hash.update(digest);
        self.frames = self
            .frames
            .checked_add(1)
            .ok_or_else(|| invalid("frame_count_overflow"))?;
        self.payload = self
            .payload
            .checked_add(u64::from(length))
            .ok_or_else(|| invalid("byte_count_overflow"))?;
        if kind == EVENT_END {
            self.events = self
                .events
                .checked_add(1)
                .ok_or_else(|| invalid("event_count_overflow"))?;
        }
        Ok(())
    }

    fn footer(&self) -> [u8; 56] {
        let mut bytes = [0u8; 56];
        bytes[..8].copy_from_slice(&self.frames.to_be_bytes());
        bytes[8..16].copy_from_slice(&self.payload.to_be_bytes());
        bytes[16..24].copy_from_slice(&self.events.to_be_bytes());
        bytes[24..].copy_from_slice(&self.hash.clone().finalize());
        bytes
    }

    fn report(&self) -> CleanArchiveStreamReport {
        CleanArchiveStreamReport {
            payload_bytes: self.payload,
            frames: self.frames,
            events: self.events,
            sha256: format!("{:x}", self.hash.clone().finalize()),
        }
    }
}

pub(super) struct Encoder<W> {
    output: W,
    totals: Totals,
}

impl<W: Write> Encoder<W> {
    pub(super) fn new(mut output: W) -> Result<Self> {
        output.write_all(MAGIC).map_err(io_err)?;
        Ok(Self {
            output,
            totals: Totals::new(),
        })
    }

    pub(super) fn control(&mut self, archive: &CleanScopedArchive, limit: usize) -> Result<()> {
        verify_archive_closure(&archive.root, &archive.snapshot)?;
        let envelope = VerifiedArchiveEnvelopeV1 {
            envelope_schema_id: ARCHIVE_ENVELOPE_SCHEMA_ID.to_string(),
            envelope_schema_version: ARCHIVE_ENVELOPE_SCHEMA_VERSION,
            root: archive.root.clone(),
            snapshot: archive.snapshot.clone(),
        };
        self.json_record(&envelope, CONTROL_MORE, CONTROL_END, limit)
    }

    fn json_record(
        &mut self,
        value: &impl serde::Serialize,
        more: u8,
        end: u8,
        limit: usize,
    ) -> Result<()> {
        let mut record = ControlWriter {
            encoder: self,
            buffered: Vec::with_capacity(CHUNK.min(limit)),
            remaining: limit,
            more,
        };
        serde_json::to_writer(&mut record, value)
            .map_err(|e| Error::config(WIRE_STAGE, e.to_string()))?;
        record.encoder.frame(end, &record.buffered)
    }

    pub(super) fn start_documents(&mut self, visual: bool) -> Result<()> {
        self.frame(DOCUMENTS_START, &[u8::from(visual)])
    }

    pub(super) fn document(&mut self, row: &ArchiveDataRow, limit: usize) -> Result<()> {
        match row {
            ArchiveDataRow::Json(doc) => self.json_record(doc, DOC_MORE, DOC_END, limit),
            ArchiveDataRow::Blob(blob) => {
                let address = serde_json::to_vec(&(&blob.namespace, &blob.key))
                    .map_err(|e| Error::config(WIRE_STAGE, e.to_string()))?;
                if address.len() > CHUNK || address.len().saturating_add(blob.value.len()) > limit {
                    return Err(invalid("blob_exceeds_operation_budget"));
                }
                self.frame(BLOB_ADDRESS, &address)?;
                self.bytes(&blob.value, BLOB_MORE, BLOB_END)
            }
        }
    }

    pub(super) fn event(&mut self, data: &[u8]) -> Result<()> {
        self.bytes(data, EVENT_MORE, EVENT_END)
    }

    fn bytes(&mut self, data: &[u8], more: u8, end: u8) -> Result<()> {
        if data.is_empty() {
            return Err(invalid("empty_record"));
        }
        let mut parts = data.chunks(CHUNK).peekable();
        while let Some(payload) = parts.next() {
            self.frame(if parts.peek().is_some() { more } else { end }, payload)?;
        }
        Ok(())
    }

    fn frame(&mut self, kind: u8, payload: &[u8]) -> Result<()> {
        let length =
            u32::try_from(payload.len()).map_err(|_| invalid("frame_exceeds_operation_budget"))?;
        let digest = Sha256::digest(payload);
        self.output.write_all(&[kind]).map_err(io_err)?;
        self.output
            .write_all(&length.to_be_bytes())
            .map_err(io_err)?;
        self.output.write_all(&digest).map_err(io_err)?;
        self.output.write_all(payload).map_err(io_err)?;
        self.totals.account(kind, length, &digest)
    }

    pub(super) fn finish(mut self) -> Result<CleanArchiveStreamReport> {
        self.output.write_all(&[FOOTER]).map_err(io_err)?;
        self.output
            .write_all(&self.totals.footer())
            .map_err(io_err)?;
        self.output.flush().map_err(io_err)?;
        Ok(self.totals.report())
    }
}

struct ControlWriter<'a, W> {
    encoder: &'a mut Encoder<W>,
    buffered: Vec<u8>,
    remaining: usize,
    more: u8,
}

impl<W: Write> Write for ControlWriter<'_, W> {
    fn write(&mut self, mut input: &[u8]) -> io::Result<usize> {
        let size = input.len();
        self.remaining = self
            .remaining
            .checked_sub(size)
            .ok_or_else(|| io::Error::other("control exceeds export budget"))?;
        while !input.is_empty() {
            if self.buffered.len() == CHUNK {
                self.encoder
                    .frame(self.more, &self.buffered)
                    .map_err(io::Error::other)?;
                self.buffered.clear();
            }
            let count = input.len().min(CHUNK - self.buffered.len());
            self.buffered.extend_from_slice(&input[..count]);
            input = &input[count..];
        }
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Decoder<R> {
    input: R,
    totals: Totals,
    pending_kind: Option<u8>,
}

impl<R: Read> Decoder<R> {
    pub(super) fn new(mut input: R) -> Result<Self> {
        let mut magic = [0u8; 8];
        input.read_exact(&mut magic).map_err(io_err)?;
        if &magic != MAGIC {
            return Err(invalid("invalid_format"));
        }
        Ok(Self {
            input,
            totals: Totals::new(),
            pending_kind: None,
        })
    }

    fn kind(&mut self) -> Result<u8> {
        if let Some(kind) = self.pending_kind.take() {
            return Ok(kind);
        }
        let mut kind = [0u8; 1];
        self.input.read_exact(&mut kind).map_err(io_err)?;
        Ok(kind[0])
    }

    fn frame(
        &mut self,
        kind: u8,
        more: u8,
        end: u8,
        remaining: usize,
        buffer: &mut Vec<u8>,
    ) -> Result<()> {
        if kind != more && kind != end {
            return Err(invalid("unexpected_frame_kind"));
        }
        let mut length = [0u8; 4];
        self.input.read_exact(&mut length).map_err(io_err)?;
        let length = u32::from_be_bytes(length);
        let count = length as usize;
        if count == 0 || count > CHUNK || (kind == more && count != CHUNK) || count > remaining {
            return Err(invalid("frame_exceeds_operation_budget"));
        }
        let mut digest = [0u8; 32];
        self.input.read_exact(&mut digest).map_err(io_err)?;
        let start = buffer.len();
        buffer
            .try_reserve_exact(count)
            .map_err(|_| invalid("allocation_failed"))?;
        buffer.resize(start + count, 0);
        self.input
            .read_exact(&mut buffer[start..])
            .map_err(io_err)?;
        if Sha256::digest(&buffer[start..])[..] != digest {
            return Err(invalid("frame_digest_mismatch"));
        }
        self.totals.account(kind, length, &digest)
    }

    pub(super) fn control(&mut self, limit: usize) -> Result<CleanScopedArchive> {
        let mut reader = ControlReader {
            decoder: self,
            bytes: Vec::new(),
            offset: 0,
            ended: false,
            remaining: limit,
            last_error: None,
        };
        let envelope: VerifiedArchiveEnvelopeV1 = match serde_json::from_reader(&mut reader) {
            Ok(env) => env,
            Err(err) => {
                if let Some(wire_err) = reader.last_error.take() {
                    return Err(wire_err);
                }
                return Err(Error::config(WIRE_STAGE, err.to_string()));
            }
        };
        if let Some(wire_err) = reader.last_error.take() {
            return Err(wire_err);
        }
        // Drain trailing EOF frame check in case serde stopped right at closing brace.
        let mut extra = [0u8; 1];
        match reader.read(&mut extra) {
            Ok(0) => {}
            Ok(_) => return Err(invalid("trailing_control_bytes")),
            Err(err) => {
                if let Some(wire_err) = reader.last_error.take() {
                    return Err(wire_err);
                }
                return Err(io_err(err));
            }
        }
        super::types::admit_archive_envelope(envelope)
    }

    pub(super) fn document_policy(&mut self) -> Result<bool> {
        let kind = self.kind()?;
        if kind != DOCUMENTS_START {
            return Err(invalid("missing_document_disclosure"));
        }
        let mut flag = Vec::new();
        self.frame(kind, 0, DOCUMENTS_START, 1, &mut flag)?;
        match flag.as_slice() {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid("invalid_document_disclosure")),
        }
    }

    pub(super) fn next_document(
        &mut self,
        visual: bool,
        allow_transcript_blobs: bool,
        limit: usize,
    ) -> Result<Option<(ArchiveDataRow, usize)>> {
        let kind = self.kind()?;
        let start = self.totals.payload;
        let document = match kind {
            DOC_MORE | DOC_END => {
                let bytes = self.record(kind, DOC_MORE, DOC_END, limit)?;
                let doc: ArchiveJsonRow = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::config(WIRE_STAGE, e.to_string()))?;
                ArchiveDataRow::Json(doc)
            }
            BLOB_ADDRESS if visual || allow_transcript_blobs => {
                let mut address = Vec::new();
                self.frame(kind, 0, BLOB_ADDRESS, limit.min(CHUNK), &mut address)?;
                let (namespace, key): (String, String) = serde_json::from_slice(&address)
                    .map_err(|e| Error::config(WIRE_STAGE, e.to_string()))?;
                if !visual && namespace != CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE {
                    return Err(invalid("unexpected_document_kind"));
                }
                let kind = self.kind()?;
                let value = self.record(kind, BLOB_MORE, BLOB_END, limit - address.len())?;
                ArchiveDataRow::Blob(ArchiveBlobRow {
                    namespace,
                    key,
                    value,
                })
            }
            FOOTER | EVENT_MORE | EVENT_END => {
                self.pending_kind = Some(kind);
                return Ok(None);
            }
            _ => return Err(invalid("unexpected_document_kind")),
        };
        Ok(Some((document, (self.totals.payload - start) as usize)))
    }

    fn record(&mut self, mut kind: u8, more: u8, end: u8, limit: usize) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        loop {
            self.frame(kind, more, end, limit - bytes.len(), &mut bytes)?;
            if kind == end {
                return Ok(bytes);
            }
            kind = self.kind()?;
        }
    }

    pub(super) fn next_event(&mut self, limit: usize) -> Result<Option<Vec<u8>>> {
        let kind = self.kind()?;
        if kind != FOOTER {
            return self.record(kind, EVENT_MORE, EVENT_END, limit).map(Some);
        }
        let mut expected = [0u8; 56];
        self.input.read_exact(&mut expected).map_err(io_err)?;
        if self.totals.footer() != expected {
            return Err(invalid("footer_mismatch"));
        }
        if self.input.read(&mut [0u8; 1]).map_err(io_err)? != 0 {
            return Err(invalid("trailing_data"));
        }
        Ok(None)
    }

    pub(super) fn report(&self) -> CleanArchiveStreamReport {
        self.totals.report()
    }
}

struct ControlReader<'a, R> {
    decoder: &'a mut Decoder<R>,
    bytes: Vec<u8>,
    offset: usize,
    ended: bool,
    remaining: usize,
    last_error: Option<Error>,
}

impl<R: Read> Read for ControlReader<'_, R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.offset == self.bytes.len() {
            if self.ended {
                return Ok(0);
            }
            self.bytes.clear();
            self.offset = 0;
            let kind = match self.decoder.kind() {
                Ok(k) => k,
                Err(err) => {
                    self.last_error = Some(err);
                    return Err(io::Error::other("control_frame_kind_error"));
                }
            };
            if let Err(err) = self.decoder.frame(
                kind,
                CONTROL_MORE,
                CONTROL_END,
                self.remaining,
                &mut self.bytes,
            ) {
                self.last_error = Some(err);
                return Err(io::Error::other("control_frame_error"));
            }
            self.remaining -= self.bytes.len();
            self.ended = kind == CONTROL_END;
        }
        let count = output.len().min(self.bytes.len() - self.offset);
        output[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}
