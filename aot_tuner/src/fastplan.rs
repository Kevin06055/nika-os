use crate::fingerprint::{FingerprintHashes, Hash};
use crate::kernel::{FastCatalog, FsBackend, Route, Target};
use crate::profile::Artifact;
use crate::runtime::{Error, Runtime};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::{Component, Path};
use std::sync::Arc;

const VERSION: u16 = 1;
pub const MAX_FASTPLAN_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    target: Target,
    route: Option<Route>,
    primary: Vec<u8>,
    secondary: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct FastFile<'a> {
    schema: u16,
    artifact: &'a Artifact,
    rows: &'a [Row],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecodedFile {
    schema: u16,
    artifact: Artifact,
    rows: Vec<Row>,
}

/// A reviewed artifact and the verified table derived from it. Load or prepare
/// once, then reuse it with Runtime::switch_prepared.
pub struct PreparedSwitch {
    artifact: Artifact,
    hash: Hash,
    fingerprints: FingerprintHashes,
    rows: Vec<Row>,
    pub(crate) catalog: Arc<FastCatalog>,
    pub(crate) prerequisites: BTreeSet<Target>,
}

impl PreparedSwitch {
    pub fn prepare(
        backend: &FsBackend,
        artifact: Artifact,
        fingerprints: FingerprintHashes,
    ) -> Result<Self, Error> {
        let rows = derive_rows(backend, &artifact);
        Self::bind(artifact, rows, fingerprints)
    }

    pub fn decode(bytes: &[u8], fingerprints: FingerprintHashes) -> Result<Self, Error> {
        if bytes.len() > MAX_FASTPLAN_BYTES {
            return Err(Error::InvalidPlan);
        }
        let mut input = rmp_serde::Deserializer::new(Cursor::new(bytes));
        input.set_max_depth(32);
        let decoded = DecodedFile::deserialize(&mut input).map_err(|_| Error::InvalidPlan)?;
        if decoded.schema != VERSION || input.position() != bytes.len() as u64 {
            return Err(Error::InvalidPlan);
        }
        Self::bind(decoded.artifact, decoded.rows, fingerprints)
    }

    fn bind(
        artifact: Artifact,
        rows: Vec<Row>,
        fingerprints: FingerprintHashes,
    ) -> Result<Self, Error> {
        let hash = Runtime::validate_plan(&artifact, fingerprints)?;
        let mut catalog = FastCatalog::default();
        if artifact.plan.steps.len() != rows.len() {
            return Err(Error::InvalidPlan);
        }
        for (step, row) in artifact.plan.steps.iter().zip(&rows) {
            if row.target != step.target
                || !matches(&row.primary, &step.value.primary)
                || !match (&row.secondary, &step.value.secondary) {
                    (None, None) => true,
                    (Some(payload), Some(value)) => matches(payload, value),
                    _ => false,
                }
            {
                return Err(Error::InvalidPlan);
            }
            if let Some((primary, secondary)) = &row.route {
                if !relative_attribute(primary)
                    || !secondary.as_deref().is_none_or(relative_attribute)
                    || secondary.is_some() != row.secondary.is_some()
                    || catalog
                        .payloads
                        .insert(primary.clone(), row.primary.clone())
                        .is_some()
                {
                    return Err(Error::InvalidPlan);
                }
                if let Some((path, payload)) = secondary.as_ref().zip(row.secondary.as_ref()) {
                    if catalog
                        .payloads
                        .insert(path.clone(), payload.clone())
                        .is_some()
                    {
                        return Err(Error::InvalidPlan);
                    }
                }
                catalog
                    .routes
                    .insert(row.target, (primary.clone(), secondary.clone()));
            }
        }
        let prerequisites = artifact
            .plan
            .steps
            .iter()
            .flat_map(|step| step.prerequisites.iter().copied())
            .collect();
        Ok(Self {
            artifact,
            hash,
            fingerprints,
            rows,
            catalog: Arc::new(catalog),
            prerequisites,
        })
    }

    pub fn bytes(&self) -> Result<Vec<u8>, Error> {
        encode(&self.artifact, &self.rows)
    }

    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }

    pub fn hash(&self) -> Hash {
        self.hash
    }

    pub(crate) fn fingerprints(&self) -> FingerprintHashes {
        self.fingerprints
    }
}

pub fn compile_bytes(backend: &FsBackend, artifact: &Artifact) -> Result<Vec<u8>, Error> {
    encode(artifact, &derive_rows(backend, artifact))
}

fn derive_rows(backend: &FsBackend, artifact: &Artifact) -> Vec<Row> {
    artifact
        .plan
        .steps
        .iter()
        .map(|step| Row {
            target: step.target,
            route: backend.resolve_paths(step.target).ok(),
            primary: payload(&step.value.primary),
            secondary: step.value.secondary.as_deref().map(payload),
        })
        .collect()
}

fn encode(artifact: &Artifact, rows: &[Row]) -> Result<Vec<u8>, Error> {
    let bytes = rmp_serde::to_vec_named(&FastFile {
        schema: VERSION,
        artifact,
        rows,
    })
    .map_err(|_| Error::InvalidPlan)?;
    if bytes.len() > MAX_FASTPLAN_BYTES {
        return Err(Error::InvalidPlan);
    }
    Ok(bytes)
}

fn payload(value: &str) -> Vec<u8> {
    let mut payload = value.as_bytes().to_vec();
    payload.push(b'\n');
    payload
}

fn matches(bytes: &[u8], value: &str) -> bool {
    bytes.strip_suffix(b"\n") == Some(value.as_bytes())
}

fn relative_attribute(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains('\\')
        && (path.starts_with("sys/") || path.starts_with("proc/sys/"))
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
