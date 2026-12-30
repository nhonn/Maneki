//! ICE candidates of a trickle session, in either direction.

use serde::{Deserialize, Serialize};

pub const MAX_CANDIDATES: usize = 128;
const MAX_CANDIDATE_BYTES: usize = 4096;
const MAX_MEDIA_INDEX: u32 = 16;
const MAX_MID_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Candidate {
    Candidate {
        candidate: String,
        #[serde(rename = "sdpMLineIndex")]
        sdp_m_line_index: u32,
        #[serde(rename = "sdpMid", default, skip_serializing_if = "Option::is_none")]
        sdp_mid: Option<String>,
    },
    Complete,
}

impl Candidate {
    fn valid(&self) -> bool {
        match self {
            Self::Complete => true,
            Self::Candidate { candidate, sdp_m_line_index, sdp_mid } => {
                candidate.starts_with("candidate:")
                    && candidate.len() <= MAX_CANDIDATE_BYTES
                    && !candidate.contains(['\r', '\n'])
                    && *sdp_m_line_index <= MAX_MEDIA_INDEX
                    && sdp_mid.as_ref().is_none_or(|mid| mid.len() <= MAX_MID_BYTES)
            }
        }
    }
}

/// One direction of the exchange: at most `MAX_CANDIDATES` valid candidates, then one completion.
#[derive(Debug, Default)]
pub struct Candidates {
    count: usize,
    complete: bool,
}

impl Candidates {
    /// Counts `candidate`, or says why the exchange can't go on.
    pub fn accept(&mut self, candidate: &Candidate) -> Result<(), &'static str> {
        if !candidate.valid() {
            return Err("invalid screen candidate");
        }
        if self.complete {
            return Err("screen candidates already complete");
        }
        match candidate {
            Candidate::Complete => self.complete = true,
            Candidate::Candidate { .. } => {
                if self.count >= MAX_CANDIDATES {
                    return Err("too many screen candidates");
                }
                self.count += 1;
            }
        }
        Ok(())
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }
}
