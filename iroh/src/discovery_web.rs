//! Browser stand-in for `discovery.rs`: a page can neither send nor receive
//! mDNS, and the browser build has only the Internet profile (web plan P-1).

use iroh::EndpointId;
use turnnet_core::routes::RouteDescriptor;
use turnnet_core::session::{Input, SessionAdvertisement};

use crate::handle::RuntimeDiagnostic;
use crate::rt::Instant;
use crate::runtime::DialError;

/// Never produced in a browser.
#[derive(Clone, Debug)]
pub(crate) enum LanEvent {}

#[derive(Clone, Debug, Default)]
pub(crate) enum Lan {
    #[default]
    Mdns,
}

pub(crate) struct LanDiscovery;

impl LanDiscovery {
    pub(crate) fn new(_: Lan, _: EndpointId) -> Self {
        Self
    }

    pub(crate) fn advertise(
        &mut self,
        _: Option<&SessionAdvertisement>,
        _: &mut Vec<RuntimeDiagnostic>,
    ) {
    }

    pub(crate) fn local_route_changed(
        &mut self,
        _: &RouteDescriptor,
        _: &mut Vec<RuntimeDiagnostic>,
    ) {
    }

    pub(crate) fn discover(&mut self, _: bool, _: &mut Vec<RuntimeDiagnostic>) {}

    pub(crate) async fn next_event(&mut self) -> LanEvent {
        std::future::pending().await
    }

    pub(crate) fn next_refresh(&self) -> Option<Instant> {
        None
    }

    pub(crate) fn on_event(&mut self, ev: LanEvent, _: Instant) -> Vec<Input> {
        match ev {}
    }

    pub(crate) fn on_refresh(&mut self, _: Instant, _: &mut Vec<RuntimeDiagnostic>) -> Vec<Input> {
        Vec::new()
    }

    pub(crate) fn probe_result(&mut self, _: Option<DialError>) {}
}
