// SPDX-License-Identifier: GPL-3.0-only
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::CoreError;
use crate::transport::{Bus, Transport};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

/// Identifies one open session. Authorizations are bound to it (AD-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionId(u64);

impl SessionId {
    /// A fixed id for tests that need one without opening a session.
    #[cfg(test)]
    pub(crate) fn for_test(raw: u64) -> Self {
        Self(raw)
    }
}

/// Exclusive owner of one transport (AD-4).
///
/// Frontends hold a `Session`, never the transport itself. Dropping the session
/// disconnects the transport, which releases any programming voltage or pin
/// drivers the adapter holds.
pub struct Session<T: Transport> {
    id: SessionId,
    bus: Bus,
    transport: Option<T>,
}

impl<T: Transport> Session<T> {
    /// Checks the bus against the transport's capabilities (AD-7), then connects.
    /// A refused bus never reaches the transport's `connect`.
    pub fn open(mut transport: T, bus: Bus) -> Result<Self, CoreError> {
        transport.capabilities().check(&bus)?;
        transport.connect(&bus)?;
        let id = SessionId(NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed));
        Ok(Self {
            id,
            bus,
            transport: Some(transport),
        })
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    pub fn bus(&self) -> Bus {
        self.bus
    }

    /// True until [`Session::close`] releases the transport. An authorisation
    /// is only valid while its session is open (AD-5).
    pub fn is_open(&self) -> bool {
        self.transport.is_some()
    }

    pub fn transport(&self) -> Result<&T, CoreError> {
        self.transport.as_ref().ok_or(CoreError::SessionClosed)
    }

    pub fn transport_mut(&mut self) -> Result<&mut T, CoreError> {
        self.transport.as_mut().ok_or(CoreError::SessionClosed)
    }

    /// Disconnects now and releases the transport. Later calls return
    /// [`CoreError::SessionClosed`].
    pub fn close(&mut self) {
        if let Some(mut transport) = self.transport.take() {
            transport.disconnect();
        }
    }
}

impl<T: Transport> Drop for Session<T> {
    fn drop(&mut self) {
        self.close();
    }
}

/// A fake transport shared by this module's tests and by the preflight tests
/// that need a real `Session`.
#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::Frame;
    use crate::transport::{BitRates, BusCapability, BusKind, CanIdWidth, Capabilities, Framing};

    #[derive(Default)]
    pub(crate) struct FakeTransport {
        pub(crate) connects: Rc<RefCell<Vec<Bus>>>,
        pub(crate) disconnects: Rc<Cell<u32>>,
        pub(crate) capabilities: Capabilities,
    }

    impl Transport for FakeTransport {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        fn connect(&mut self, bus: &Bus) -> Result<(), CoreError> {
            self.connects.borrow_mut().push(*bus);
            Ok(())
        }

        fn disconnect(&mut self) {
            self.disconnects.set(self.disconnects.get() + 1);
        }

        fn send(&mut self, _bytes: &[u8]) -> Result<(), CoreError> {
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Frame>, CoreError> {
            Ok(None)
        }
    }

    pub(crate) fn can_profile() -> Capabilities {
        Capabilities {
            buses: vec![BusCapability {
                kind: BusKind::RawCan,
                framing: Framing::RawFrames,
                bitrates: BitRates::Fixed(&[500_000]),
            }],
            ..Capabilities::default()
        }
    }

    pub(crate) fn raw_can_500k() -> Bus {
        Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        }
    }

    /// An open session over the fake transport.
    pub(crate) fn open_fake_session() -> Session<FakeTransport> {
        let transport = FakeTransport {
            capabilities: can_profile(),
            ..FakeTransport::default()
        };
        Session::open(transport, raw_can_500k()).expect("open")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::test_support::{FakeTransport, can_profile, raw_can_500k};

    use super::*;

    use crate::transport::{CanIdWidth, Capabilities};

    #[test]
    fn is_open_turns_false_after_close() {
        let mut session = super::test_support::open_fake_session();
        assert!(session.is_open());
        session.close();
        assert!(!session.is_open());
    }

    #[test]
    fn open_connects_once_and_drop_disconnects_once() {
        let disconnects = Rc::new(Cell::new(0));
        let transport = FakeTransport {
            disconnects: Rc::clone(&disconnects),
            capabilities: can_profile(),
            ..FakeTransport::default()
        };

        let session = Session::open(transport, raw_can_500k()).expect("open");
        assert_eq!(disconnects.get(), 0);
        drop(session);
        assert_eq!(disconnects.get(), 1);
    }

    #[test]
    fn close_releases_transport_once_and_later_access_fails() {
        let disconnects = Rc::new(Cell::new(0));
        let transport = FakeTransport {
            disconnects: Rc::clone(&disconnects),
            capabilities: can_profile(),
            ..FakeTransport::default()
        };

        let mut session = Session::open(transport, raw_can_500k()).expect("open");
        session.close();
        session.close();
        assert_eq!(disconnects.get(), 1);
        assert_eq!(session.transport().err(), Some(CoreError::SessionClosed));
    }

    #[test]
    fn refused_bus_never_reaches_connect() {
        let connects = Rc::new(RefCell::new(Vec::new()));
        let transport = FakeTransport {
            connects: Rc::clone(&connects),
            capabilities: can_profile(),
            ..FakeTransport::default()
        };
        let unsupported = Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 250_000,
        };

        let result = Session::open(transport, unsupported);
        assert_eq!(
            result.err(),
            Some(CoreError::Unsupported {
                capability: "bit rate",
            })
        );
        assert!(connects.borrow().is_empty());
    }

    #[test]
    fn unknown_adapter_supports_no_bus() {
        let capabilities = Capabilities::most_restrictive();
        assert_eq!(
            capabilities.check(&raw_can_500k()),
            Err(CoreError::Unsupported {
                capability: "raw CAN",
            })
        );
        assert!(!capabilities.pin_control);
        assert!(!capabilities.programming_voltage);
    }
}
