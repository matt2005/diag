// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic scripts on the phone: check, plan and run, over the adapter's J2534 session. The
//! checks, the plan and the report are the shared steps in `opencardev-script` (`frontend`), the
//! same ones the CLI and the desktop window run. This module adds only what the phone needs: the
//! identity gate and the J2534 session it shares with the VIN read ([`j2534::with_admitted`]), and a
//! link to one ECU.
//!
//! A J2534 logical channel takes one receive ID, so a script runs on the phone only when every
//! request in its flow addresses the same ECU. A script with more ECUs is refused before the
//! adapter is switched. The desktop has no such limit: its raw CAN session takes one ID per request.
//!
//! A refusal (a bad script, an evidence label that is neither `bench` nor `vehicle`, or more than one
//! ECU) comes back as a [`ScriptResult`] with `refused` set and the catalogue's line, and nothing is
//! sent. Only a failure of the adapter is an error. Host tests use scripted pipes only.

use std::sync::Arc;

use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing, Session, Transport};
use opencardev_link::AdapterIsoTpLink;
use opencardev_present::{Locale, Message, plan_lines};
use opencardev_script::{
    Addressing, Exchange, Script, addresses, load, parse_evidence, plan_of, report,
};
use opencardev_services::exchange::{Timing as ExchangeTiming, exchange as send_request};

use crate::j2534;
use crate::{BytePipe, ScanError};

/// What a script export returns. `refused` is set when the script was not checked or not run, and
/// `lines` then holds the one line that says why. Otherwise `lines` is the review, the plan or the
/// report of the run.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScriptResult {
    pub refused: bool,
    pub lines: Vec<String>,
}

impl ScriptResult {
    pub(crate) fn refusal(line: String) -> Self {
        Self {
            refused: true,
            lines: vec![line],
        }
    }

    pub(crate) fn accepted(lines: Vec<String>) -> Self {
        Self {
            refused: false,
            lines,
        }
    }
}

/// Checks a script's bytes and returns its review: the lines the desktop's `script check` prints.
/// Connects to nothing and sends nothing.
#[uniffi::export]
pub fn script_review(source: String, bytes: Vec<u8>, locale: String) -> ScriptResult {
    let locale = Locale::from_tag(&locale);
    match load(&source, &bytes, locale) {
        Ok((script, _hash)) => {
            ScriptResult::accepted(opencardev_script::check_lines(&script, locale))
        }
        Err(line) => ScriptResult::refusal(line),
    }
}

/// The plan a run shows before it asks: the device the user chose, the bus the script names, every
/// ECU its flow addresses and the action with the worst case. Connects nothing and sends nothing,
/// so the phone can show it before the adapter is opened. The adapter's identity and capabilities
/// are checked when the run opens its session, before anything is sent.
#[uniffi::export]
pub fn script_plan(
    source: String,
    bytes: Vec<u8>,
    device: String,
    evidence: String,
    locale: String,
) -> ScriptResult {
    let locale = Locale::from_tag(&locale);
    if let Err(line) = parse_evidence(&evidence, locale) {
        return ScriptResult::refusal(line);
    }
    match load(&source, &bytes, locale) {
        Ok((script, _hash)) => {
            ScriptResult::accepted(plan_lines(&plan_of(&script, &device, locale)))
        }
        Err(line) => ScriptResult::refusal(line),
    }
}

/// Runs a script over the adapter's J2534 session and returns the record line and the trace. The
/// caller confirms the plan first. The adapter is switched to J2534 and identified, and the identity
/// gate runs before anything is sent. The session closes when the run ends, and the caller closes
/// the byte pipe, so the link reverts to ELM327.
#[uniffi::export]
pub fn script_run(
    pipe: Arc<dyn BytePipe>,
    source: String,
    bytes: Vec<u8>,
    device: String,
    evidence: String,
    locale: String,
) -> Result<ScriptResult, ScanError> {
    let locale = Locale::from_tag(&locale);
    let evidence = match parse_evidence(&evidence, locale) {
        Ok(evidence) => evidence,
        Err(line) => return Ok(ScriptResult::refusal(line)),
    };
    let (script, hash) = match load(&source, &bytes, locale) {
        Ok(checked) => checked,
        Err(line) => return Ok(ScriptResult::refusal(line)),
    };
    let address = match one_ecu(&script, locale) {
        Ok(address) => address,
        Err(line) => return Ok(ScriptResult::refusal(line)),
    };
    let bus = Bus::IsoTp {
        bitrate_bps: script.bus_bps,
        addressing: IsoTpAddressing {
            id_width: CanIdWidth::Bits11,
            receive_id: address.reply_id,
            transmit_id: address.request_id,
            extended: None,
        },
    };
    let lines = j2534::with_admitted(
        pipe,
        &j2534::SESSION_OPEN,
        &j2534::Timing::default(),
        |admitted| {
            let mut session = Session::open(admitted.transport, bus)?;
            let transport = session.transport_mut()?;
            let mut exchange = Channels::new(transport, vec![(address, bus)])?;
            let trace = opencardev_script::run(&script, &mut exchange);
            Ok(report(&script, &device, evidence, &hash, &trace, locale))
        },
    )?;
    Ok(ScriptResult::accepted(lines))
}

/// The line that says where a run's record went, or why it could not be written: the catalogue's
/// words for a saved record or a failed write. Kotlin writes the file and passes the failure, if any.
#[uniffi::export]
pub fn script_record_line(path: String, failure: Option<String>, locale: String) -> String {
    let locale = Locale::from_tag(&locale);
    match failure {
        None => Message::ScriptRecordSaved { path: &path }.render(locale),
        Some(detail) => Message::ScriptRecordError {
            path: &path,
            detail: &detail,
        }
        .render(locale),
    }
}

/// The one ECU a phone run can address. A script with more, or none, is refused before the adapter
/// is opened: the refusal line is the catalogue's.
fn one_ecu(script: &Script, locale: Locale) -> Result<Addressing, String> {
    let found = addresses(script);
    match found.as_slice() {
        [address] => Ok(*address),
        other => Err(Message::ScriptOneEcuOnly { count: other.len() }.render(locale)),
    }
}

/// The exchange over the channels one session opened. Channel `i` is the one ECU `i` was given when
/// the session opened, so a request goes out on the channel of the ECU it addresses, and the ECU keeps
/// its own receive identifier. A request on an ECU the session did not open is refused before anything
/// is sent.
pub(crate) struct Channels<'t, T: Transport> {
    transport: &'t mut T,
    channels: Vec<(Addressing, Bus)>,
}

impl<'t, T: Transport> Channels<'t, T> {
    /// Checks each channel's bus is adapter-framed, so a transport that does not frame it is refused
    /// before the first request rather than on it.
    pub(crate) fn new(
        transport: &'t mut T,
        channels: Vec<(Addressing, Bus)>,
    ) -> Result<Self, CoreError> {
        for (_, bus) in &channels {
            AdapterIsoTpLink::new(&mut *transport, bus)?;
        }
        Ok(Self {
            transport,
            channels,
        })
    }
}

impl<T: Transport> Exchange for Channels<'_, T> {
    fn exchange(
        &mut self,
        addressing: Addressing,
        request: &[u8],
        timing: ExchangeTiming,
    ) -> Result<Vec<u8>, CoreError> {
        let Some(index) = self
            .channels
            .iter()
            .position(|(channel, _)| *channel == addressing)
        else {
            return Err(CoreError::InvalidArgument {
                what: "script addresses an ECU the session did not open",
            });
        };
        let (_, bus) = self.channels[index];
        self.transport.select_channel(index)?;
        let mut link = AdapterIsoTpLink::new(&mut *self.transport, &bus)?;
        send_request(&mut link, request, timing)
    }
}
