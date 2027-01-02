//! The browser's outbound HTTP backend for the shared transport seam (gh #686,
//! gh #690): every request and body read crosses `lca:embed/io`, and the
//! JavaScript half (gh #693) answers it.

use lca_tools::transport::{
    AddressPolicy, BodySource, HeaderMap, HeaderName, HeaderValue, HttpTransport, OutboundRequest,
    OutboundResponse, TransportError, TransportFuture,
};

use crate::reactor::{Completion, abort, submit};
use crate::types::{HttpRequest, Op, Outcome};

/// The wasm transport over the host's `http-start` / `http-read` operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebTransport;

impl HttpTransport for WebTransport {
    fn start(&self, request: OutboundRequest) -> TransportFuture<'_, OutboundResponse> {
        Box::pin(async move {
            let headers = request
                .headers
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_string(),
                        String::from_utf8_lossy(value.as_bytes()).into_owned(),
                    )
                })
                .collect();
            let wire = HttpRequest {
                method: request.method.as_str().to_string(),
                url: request.url.to_string(),
                headers,
                body: Some(request.body),
            };
            let completion = submit(Op::HttpStart(wire));
            let body_id = completion.id();
            match completion.await {
                Outcome::HttpHead(head) => {
                    let mut headers = HeaderMap::new();
                    for (name, value) in head.headers {
                        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|err| {
                            TransportError::Connect(format!("invalid response header name: {err}"))
                        })?;
                        let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|err| {
                            TransportError::Connect(format!("invalid response header value: {err}"))
                        })?;
                        headers.append(name, value);
                    }
                    Ok(OutboundResponse {
                        status: head.status,
                        headers,
                        body: Box::new(WebBody {
                            id: body_id,
                            closed: false,
                        }),
                    })
                }
                Outcome::Failed(message) => Err(TransportError::Connect(message)),
                other => Err(TransportError::Connect(format!(
                    "unexpected http-start outcome: {other:?}"
                ))),
            }
        })
    }

    fn address_policy(&self) -> AddressPolicy {
        AddressPolicy::HostnameOnly
    }
}

struct WebBody {
    id: u64,
    closed: bool,
}

impl BodySource for WebBody {
    fn next_chunk(&mut self, max: usize) -> TransportFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            let max = u32::try_from(max).unwrap_or(u32::MAX);
            let completion: Completion = submit(Op::HttpRead { body: self.id, max });
            match completion.await {
                Outcome::HttpChunk(Some(bytes)) => Ok(Some(bytes)),
                Outcome::HttpChunk(None) => {
                    self.closed = true;
                    Ok(None)
                }
                Outcome::Failed(message) => Err(TransportError::Body(message)),
                other => Err(TransportError::Body(format!(
                    "unexpected http-read outcome: {other:?}"
                ))),
            }
        })
    }
}

impl Drop for WebBody {
    fn drop(&mut self) {
        if !self.closed {
            abort(self.id);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::reactor::{HostIo, install};
    use crate::types::{Event, HttpHead, Op, Outcome};
    use lca_tools::rt::local;
    use lca_tools::transport::Method;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    #[derive(Default)]
    struct ScriptState {
        next: u64,
        aborted: Vec<u64>,
        queued: VecDeque<Vec<Event>>,
        submitted: Vec<Op>,
    }

    struct ScriptHost {
        state: Rc<RefCell<ScriptState>>,
    }

    impl HostIo for ScriptHost {
        fn submit(&self, op: Op) -> u64 {
            let mut state = self.state.borrow_mut();
            state.next += 1;
            state.submitted.push(op);
            state.next
        }

        fn abort(&self, id: u64) {
            self.state.borrow_mut().aborted.push(id);
        }

        fn wait(&self, _timeout_ms: Option<u32>) -> Vec<Event> {
            self.state
                .borrow_mut()
                .queued
                .pop_front()
                .unwrap_or_default()
        }
    }

    fn install_script() -> Rc<RefCell<ScriptState>> {
        let state = Rc::new(RefCell::new(ScriptState::default()));
        install(Rc::new(ScriptHost {
            state: state.clone(),
        }));
        state
    }

    fn request() -> OutboundRequest {
        OutboundRequest {
            method: Method::GET,
            url: "https://example.test/a".parse().expect("uri"),
            headers: HeaderMap::new(),
            body: Vec::new(),
            checked_addresses: Vec::new(),
        }
    }

    // Verifies: gh #690 - the HTTP adapter starts a request, reads the head
    // and streams body chunks until `none` closes the body.
    #[test]
    fn an_http_start_reads_the_head_then_streams_the_body_to_the_end() {
        let state = install_script();
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            1,
            Outcome::HttpHead(HttpHead {
                status: 200,
                headers: vec![("content-type".to_string(), "text/plain".to_string())],
            }),
        )]);
        let response = local::block_on(WebTransport.start(request())).expect("head");
        assert_eq!(response.status, 200);
        assert_eq!(
            response
                .headers
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("text/plain")
        );
        let mut body = response.body;
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            2,
            Outcome::HttpChunk(Some(b"hello".to_vec())),
        )]);
        let chunk = local::block_on(body.next_chunk(1024))
            .expect("chunk")
            .expect("bytes");
        assert_eq!(chunk, b"hello");
        state
            .borrow_mut()
            .queued
            .push_back(vec![Event::Completed(3, Outcome::HttpChunk(None))]);
        assert!(
            local::block_on(body.next_chunk(1024))
                .expect("end")
                .is_none()
        );
        drop(body);
        assert!(
            state.borrow().aborted.is_empty(),
            "an exhausted body is not aborted"
        );
        assert!(matches!(
            state.borrow().submitted.last(),
            Some(Op::HttpRead { body: 1, max: 1024 })
        ));
    }

    // Verifies: gh #690 - dropping an open body aborts its request so the host
    // closes the stream.
    #[test]
    fn dropping_an_open_body_aborts_it() {
        let state = install_script();
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            1,
            Outcome::HttpHead(HttpHead {
                status: 200,
                headers: Vec::new(),
            }),
        )]);
        let response = local::block_on(WebTransport.start(request())).expect("head");
        drop(response.body);
        assert_eq!(state.borrow().aborted, vec![1]);
    }

    // Verifies: gh #690 - a failed request maps to a connect error.
    #[test]
    fn a_failed_request_is_a_connect_error() {
        let state = install_script();
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            1,
            Outcome::Failed("the page refused the origin".to_string()),
        )]);
        let error = match local::block_on(WebTransport.start(request())) {
            Err(error) => error,
            Ok(_) => panic!("the request must fail"),
        };
        assert!(error.to_string().contains("the page refused the origin"));
    }
}
