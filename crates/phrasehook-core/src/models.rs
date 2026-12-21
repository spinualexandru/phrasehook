//! Model registry, verified auto-download, extraction, and local resolution.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use crate::config::Precision;
use crate::paths;
use crate::util::expand_user;

/// Download progress callback: `(bytes_downloaded, total_bytes_if_known)`.
pub type Progress<'a> = Option<&'a mut dyn FnMut(u64, Option<u64>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokensType {
    Bpe,
    PhonePpinyin,
}

impl TokensType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bpe => "bpe",
            Self::PhonePpinyin => "phone+ppinyin",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct KwsModelSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub archive_name: &'static str,
    pub extracted_dir: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub tokens_type: TokensType,
    pub size_mb: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedKwsModel {
    pub name: String,
    pub model_dir: PathBuf,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub tokens_type: TokensType,
    pub bpe_model: Option<PathBuf>,
    pub lexicon: Option<PathBuf>,
}

pub const KWS_MODEL_REGISTRY: &[KwsModelSpec] = &[
    KwsModelSpec {
        name: "gigaspeech-en",
        description: "English open-vocabulary Zipformer 3.3M (GigaSpeech 10k h, BPE subwords)",
        archive_name: "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
        extracted_dir: "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
        sha256: "f170013b4716e41b62b9bfd809687c207cef798ef9bc6534d524e17af9b6561a",
        tokens_type: TokensType::Bpe,
        size_mb: 16,
    },
    KwsModelSpec {
        name: "zh-en",
        description: "Bilingual Chinese + English Zipformer 3M (2025-12-20, phone+ppinyin)",
        archive_name: "sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20.tar.bz2",
        extracted_dir: "sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20.tar.bz2",
        sha256: "68447f4fbc67e70eee3a93961f36e81e98f47aef73ce7e7ca00885c6cd3616a6",
        tokens_type: TokensType::PhonePpinyin,
        size_mb: 31,
    },
];

pub const SILERO_VAD_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx";
pub const SILERO_VAD_FILENAME: &str = "silero_vad.onnx";

pub fn find_kws_spec(name: &str) -> Option<&'static KwsModelSpec> {
    KWS_MODEL_REGISTRY.iter().find(|spec| spec.name == name)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(hex)
}

fn download_file(url: &str, dest: &Path, mut progress: Progress) -> Result<()> {
    let parent = dest.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    // Deleted on drop unless persisted to `dest`; the mode `File::create` gives, after umask.
    let mut builder = tempfile::Builder::new();
    builder.prefix(".dl-");
    #[cfg(unix)]
    builder.permissions(fs::Permissions::from_mode(0o666));
    let mut out = builder.tempfile_in(parent)?;

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent(concat!("phrasehook/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let resp = agent
        .get(url)
        .call()
        .map_err(|err| anyhow!("Download failed for {url}: {err}"))?;
    let total = resp
        .headers()
        .get("Content-Length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());

    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 128 * 1024];
    let mut downloaded = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .with_context(|| format!("Download interrupted for {url}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        downloaded += n as u64;
        if let Some(cb) = progress.as_mut() {
            cb(downloaded, total);
        }
    }
    out.flush()?;
    out.persist(dest)?;
    Ok(())
}

/// Locate encoder/decoder/joiner ONNX file in a sherpa-onnx model directory.
fn find_onnx(model_dir: &Path, prefix: &str, prefer_int8: bool) -> Result<PathBuf> {
    let mut int8_matches = Vec::new();
    let mut fp32_matches = Vec::new();
    for entry in fs::read_dir(model_dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) || !name.ends_with(".onnx") {
            continue;
        }
        if name.ends_with(".int8.onnx") {
            int8_matches.push(path);
        } else {
            fp32_matches.push(path);
        }
    }
    int8_matches.sort();
    fp32_matches.sort();

    let first = |v: &Vec<PathBuf>| v.first().cloned();
    if prefer_int8 && let Some(p) = first(&int8_matches) {
        return Ok(p);
    }
    first(&fp32_matches)
        .or_else(|| first(&int8_matches))
        .ok_or_else(|| anyhow!("Could not find '{prefix}*.onnx' in {}", model_dir.display()))
}

/// Inspect a local sherpa-onnx KWS model directory and resolve its files.
pub fn resolve_local_kws_model(
    model_dir: &Path,
    precision: Precision,
    name: Option<&str>,
) -> Result<ResolvedKwsModel> {
    if !model_dir.is_dir() {
        bail!(
            "KWS model directory does not exist: {}",
            model_dir.display()
        );
    }

    let tokens = model_dir.join("tokens.txt");
    if !tokens.is_file() {
        bail!("Missing tokens.txt in {}", model_dir.display());
    }

    let use_int8 = precision == Precision::Int8;
    // Sherpa-ONNX best practice: int8 encoder + int8 joiner + fp32 decoder (decoder is tiny ~1MB)
    let encoder = find_onnx(model_dir, "encoder", use_int8)?;
    let decoder = find_onnx(model_dir, "decoder", false)?;
    let joiner = find_onnx(model_dir, "joiner", use_int8)?;

    let bpe_model = model_dir.join("bpe.model");
    let mut lexicon = model_dir.join("en.phone");
    if !lexicon.is_file() {
        let alt_lex = model_dir.join("lexicon.txt");
        if alt_lex.is_file() {
            lexicon = alt_lex;
        }
    }

    let (tokens_type, bpe_model, lexicon) = if bpe_model.is_file() {
        (TokensType::Bpe, Some(bpe_model), None)
    } else if lexicon.is_file() {
        (TokensType::PhonePpinyin, None, Some(lexicon))
    } else {
        bail!(
            "Model directory {} must contain either 'bpe.model' or 'en.phone'/'lexicon.txt'.",
            model_dir.display()
        );
    };

    let dir_name = model_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(ResolvedKwsModel {
        name: name.map(str::to_string).unwrap_or(dir_name),
        model_dir: model_dir.to_path_buf(),
        encoder,
        decoder,
        joiner,
        tokens,
        tokens_type,
        bpe_model,
        lexicon,
    })
}

fn extract_archive(
    archive_path: &Path,
    spec: &KwsModelSpec,
    root: &Path,
    target_dir: &Path,
) -> Result<()> {
    // Deleted, with whatever is left in it, on drop.
    let extract_tmp = tempfile::Builder::new()
        .prefix(".extract-")
        .tempdir_in(root)?;
    let extract_tmp = extract_tmp.path();

    let decoder = bzip2::read::BzDecoder::new(File::open(archive_path)?);
    tar::Archive::new(decoder)
        .unpack(extract_tmp)
        .with_context(|| format!("Failed to extract {}", spec.archive_name))?;

    let mut extracted_src = extract_tmp.join(spec.extracted_dir);
    if !extracted_src.is_dir() {
        let subdirs: Vec<PathBuf> = fs::read_dir(extract_tmp)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect();
        match subdirs.as_slice() {
            [only] => extracted_src = only.clone(),
            _ => bail!("Unexpected archive structure in {}", spec.archive_name),
        }
    }
    if target_dir.exists() {
        fs::remove_dir_all(target_dir)?;
    }
    fs::rename(&extracted_src, target_dir)?;
    Ok(())
}

/// Resolve a preset name or local directory, downloading & verifying if needed.
pub fn ensure_kws_model(
    model_ref: &str,
    precision: Precision,
    models_dir: Option<&Path>,
    auto_download: bool,
    progress: Progress,
) -> Result<ResolvedKwsModel> {
    let root = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::models_dir);

    let Some(spec) = find_kws_spec(model_ref) else {
        return resolve_local_kws_model(&expand_user(model_ref), precision, None);
    };

    let target_dir = root.join(spec.extracted_dir);
    if target_dir.is_dir() && target_dir.join("tokens.txt").is_file() {
        return resolve_local_kws_model(&target_dir, precision, Some(spec.name));
    }

    if !auto_download {
        bail!(
            "Model '{0}' is not downloaded yet. Run 'phrasehook model download {0}'.",
            spec.name
        );
    }

    // Concurrent engines share the archive through verification, extraction and cleanup.
    // Recheck after waiting so only the first caller installs the model.
    static INSTALL: Mutex<()> = Mutex::new(());
    let _install = INSTALL.lock().unwrap_or_else(|err| err.into_inner());
    if target_dir.join("tokens.txt").is_file() {
        return resolve_local_kws_model(&target_dir, precision, Some(spec.name));
    }

    fs::create_dir_all(&root)?;
    let archive_path = root.join(spec.archive_name);
    let result = (|| -> Result<()> {
        download_file(spec.url, &archive_path, progress)?;
        let actual_sha = sha256_file(&archive_path)?;
        if !spec.sha256.is_empty() && actual_sha != spec.sha256 {
            bail!(
                "SHA256 mismatch for {}: expected {}, got {}",
                spec.archive_name,
                spec.sha256,
                actual_sha
            );
        }
        extract_archive(&archive_path, spec, &root, &target_dir)
    })();
    let _ = fs::remove_file(&archive_path);
    result?;

    resolve_local_kws_model(&target_dir, precision, Some(spec.name))
}

fn vad_file_ok(path: &Path) -> bool {
    path.metadata()
        .map(|m| m.is_file() && m.len() > 100_000)
        .unwrap_or(false)
}

/// Ensure silero_vad.onnx is present locally.
pub fn ensure_silero_vad(
    models_dir: Option<&Path>,
    auto_download: bool,
    progress: Progress,
) -> Result<PathBuf> {
    let root = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::models_dir);
    let vad_path = root.join(SILERO_VAD_FILENAME);
    if vad_file_ok(&vad_path) {
        return Ok(vad_path);
    }

    if !auto_download {
        bail!(
            "Silero VAD model not found at {}. Run 'phrasehook model download'.",
            vad_path.display()
        );
    }

    static INSTALL: Mutex<()> = Mutex::new(());
    let _install = INSTALL.lock().unwrap_or_else(|err| err.into_inner());
    if !vad_file_ok(&vad_path) {
        download_file(SILERO_VAD_URL, &vad_path, progress)?;
    }
    Ok(vad_path)
}

pub fn is_kws_model_installed(model_ref: &str, models_dir: Option<&Path>) -> bool {
    let dir = match find_kws_spec(model_ref) {
        Some(spec) => models_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(paths::models_dir)
            .join(spec.extracted_dir),
        None => expand_user(model_ref),
    };
    dir.is_dir() && dir.join("tokens.txt").is_file()
}

pub fn is_vad_installed(models_dir: Option<&Path>) -> bool {
    let root = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::models_dir);
    vad_file_ok(&root.join(SILERO_VAD_FILENAME))
}
