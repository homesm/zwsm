//! The JSON-RPC 2.0 envelope.

use std::borrow::Cow;

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > 500 {
            let mut cut = 500;
            while !message.is_char_boundary(cut) {
                cut -= 1;
            }
            message.truncate(cut);
        }
        RpcError {
            code,
            message,
            data: None,
        }
    }
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

/// A message as received, its contents still the text they came in: the core
/// and the module kit read them from it straight into the type each method
/// has ([`Contents::read`]), with nothing built in between.
#[derive(Debug, Clone, PartialEq)]
pub enum Received<'a> {
    Request {
        id: u64,
        method: Cow<'a, str>,
        params: Contents<'a>,
    },
    Notification {
        method: Cow<'a, str>,
        params: Contents<'a>,
    },
    Response {
        id: u64,
        result: Contents<'a>,
    },
    Error {
        id: Option<u64>,
        error: RpcError,
    },
}

/// The `params` or the `result` of a message, as the text of the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contents<'a> {
    text: &'a str,
    of: Of,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Params,
    /// A message without `params`: read as an empty object.
    NoParams,
    Result,
}

impl<'a> Contents<'a> {
    /// The contents as a `T`. An error's place is one in the whole message.
    pub fn read<T: Deserialize<'a>>(&self) -> serde_json::Result<T> {
        #[derive(Deserialize)]
        struct Params<T> {
            params: T,
        }
        #[derive(Deserialize)]
        struct Answer<T> {
            result: T,
        }
        match self.of {
            Of::Params => serde_json::from_str::<Params<T>>(self.text).map(|p| p.params),
            Of::NoParams => serde_json::from_str("{}"),
            Of::Result => serde_json::from_str::<Answer<T>>(self.text).map(|a| a.result),
        }
    }
}

/// The envelope alone: of `params` and `result` only whether they are there
/// (null counts as not there).
#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    jsonrpc: Cow<'a, str>,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default, borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(default)]
    params: Option<IgnoredAny>,
    #[serde(default)]
    result: Option<IgnoredAny>,
    #[serde(default)]
    error: Option<RpcError>,
}

impl<'a> Received<'a> {
    pub fn parse(text: &'a str) -> Result<Received<'a>, RpcError> {
        let raw: Envelope = serde_json::from_str(text)
            .map_err(|e| RpcError::new(crate::code::PARSE, format!("not a JSON-RPC message: {e}")))?;
        if raw.jsonrpc != "2.0" {
            return Err(RpcError::new(
                crate::code::INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let id = match raw.id {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => match n.as_u64() {
                Some(i) if i >= 1 => Some(i),
                _ => {
                    return Err(RpcError::new(
                        crate::code::INVALID_REQUEST,
                        "id must be a positive integer",
                    ));
                }
            },
            Some(_) => {
                return Err(RpcError::new(
                    crate::code::INVALID_REQUEST,
                    "id must be an integer",
                ));
            }
        };
        let of = if raw.params.is_some() {
            Of::Params
        } else {
            Of::NoParams
        };
        let params = Contents { text, of };
        match (raw.method, id, raw.result, raw.error) {
            (Some(method), Some(id), None, None) => Ok(Received::Request { id, method, params }),
            (Some(method), None, None, None) => Ok(Received::Notification { method, params }),
            (None, Some(id), Some(_), None) => Ok(Received::Response {
                id,
                result: Contents { text, of: Of::Result },
            }),
            (None, id, None, Some(error)) => Ok(Received::Error { id, error }),
            _ => Err(RpcError::new(
                crate::code::INVALID_REQUEST,
                "not a request, notification or response",
            )),
        }
    }
}

/// A message as received, its contents as any JSON: for a test that plays
/// the core or a module and looks into what came. A program reads
/// [`Received`].
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Request { id: u64, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: u64, result: Value },
    Error { id: Option<u64>, error: RpcError },
}

impl Incoming {
    pub fn parse(text: &str) -> Result<Incoming, RpcError> {
        let any = |c: Contents| {
            c.read::<Value>()
                .map_err(|e| RpcError::new(crate::code::PARSE, format!("not a JSON-RPC message: {e}")))
        };
        Ok(match Received::parse(text)? {
            Received::Request { id, method, params } => Incoming::Request {
                id,
                method: method.into_owned(),
                params: any(params)?,
            },
            Received::Notification { method, params } => Incoming::Notification {
                method: method.into_owned(),
                params: any(params)?,
            },
            Received::Response { id, result } => Incoming::Response {
                id,
                result: any(result)?,
            },
            Received::Error { id, error } => Incoming::Error { id, error },
        })
    }
}

/// A message to send, written from its parts straight to its text.
#[derive(Serialize)]
struct Sent<'a, P: ?Sized, R: ?Sized> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a P>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a R>,
}

/// The message as text. The protocol's messages have text keys and plain
/// values: none fails to be written.
fn text(message: &impl Serialize) -> String {
    let text = serde_json::to_string(message);
    debug_assert!(text.is_ok(), "a message that cannot be written: {text:?}");
    text.unwrap_or_default()
}

pub fn request(id: u64, method: &str, params: &(impl Serialize + ?Sized)) -> String {
    text(&Sent::<_, ()> {
        jsonrpc: "2.0",
        id: Some(id),
        method: Some(method),
        params: Some(params),
        result: None,
    })
}

pub fn notification(method: &str, params: &(impl Serialize + ?Sized)) -> String {
    text(&Sent::<_, ()> {
        jsonrpc: "2.0",
        id: None,
        method: Some(method),
        params: Some(params),
        result: None,
    })
}

pub fn response(id: u64, result: &(impl Serialize + ?Sized)) -> String {
    text(&Sent::<(), _> {
        jsonrpc: "2.0",
        id: Some(id),
        method: None,
        params: None,
        result: Some(result),
    })
}

/// An error answer; `id` is null when the request's could not be read.
pub fn error(id: Option<u64>, error: &RpcError) -> String {
    #[derive(Serialize)]
    struct Failed<'a> {
        jsonrpc: &'static str,
        id: Option<u64>,
        error: &'a RpcError,
    }
    text(&Failed {
        jsonrpc: "2.0",
        id,
        error,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_each_kind() {
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":1,"method":"health"}"#),
            Ok(Incoming::Request { id: 1, .. })
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","method":"gap","params":{"reason":"overflow"}}"#),
            Ok(Incoming::Notification { .. })
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#),
            Ok(Incoming::Response { .. })
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"x"}}"#),
            Ok(Incoming::Error { id: None, .. })
        ));
        assert!(Incoming::parse(r#"{"jsonrpc":"2.0","id":"a","method":"x"}"#).is_err());
        assert!(Incoming::parse(r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#).is_err());
        assert!(Incoming::parse("[").is_err());
    }

    #[test]
    fn contents_are_read_where_they_stand() {
        // `params` before `method`, an unknown field beside them.
        let text = r#"{"params":{"a":[1,2],"later":{}},"future":{"params":1},"jsonrpc":"2.0","method":"m"}"#;
        let Ok(Received::Notification { method, params }) = Received::parse(text) else {
            panic!("a notification");
        };
        #[derive(Deserialize)]
        struct A {
            a: Vec<u8>,
        }
        assert_eq!(
            (method.as_ref(), params.read::<A>().unwrap().a),
            ("m", vec![1, 2])
        );
        assert!(params.read::<Vec<u8>>().is_err());

        let answer = Received::parse(r#"{"jsonrpc":"2.0","id":7,"result":[true]}"#);
        let Ok(Received::Response { id: 7, result }) = answer else {
            panic!("a response");
        };
        assert_eq!(result.read::<Vec<bool>>().unwrap(), [true]);
    }

    #[test]
    fn no_params_and_null_params_are_an_empty_object() {
        for text in [
            r#"{"jsonrpc":"2.0","id":1,"method":"health"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"health","params":null}"#,
        ] {
            let Ok(Received::Request { params, .. }) = Received::parse(text) else {
                panic!("a request");
            };
            assert_eq!(params.read::<Value>().unwrap(), json!({}));
        }
        // An answer of null is none.
        assert!(Received::parse(r#"{"jsonrpc":"2.0","id":1,"result":null}"#).is_err());
    }

    #[test]
    fn a_method_written_with_escapes_is_read() {
        let text = r#"{"jsonrpc":"2.0","method":"values\u002echanged"}"#;
        assert!(matches!(
            Received::parse(text),
            Ok(Received::Notification { method, .. }) if method == "values.changed"
        ));
    }

    #[test]
    fn what_is_sent_is_what_it_was_made_of() {
        let read = |text: String| serde_json::from_str::<Value>(&text).unwrap();
        // A number JSON has no word for is null, as in any JSON of serde's.
        let p = (f64::NAN, "a\"b", None::<u8>);
        assert_eq!(
            read(request(3, "m", &p)),
            json!({"jsonrpc": "2.0", "id": 3, "method": "m", "params": [null, "a\"b", null]})
        );
        assert_eq!(
            read(notification("m", &json!({"a": 1}))),
            json!({"jsonrpc": "2.0", "method": "m", "params": {"a": 1}})
        );
        assert_eq!(
            read(response(4, &Value::Null)),
            json!({"jsonrpc": "2.0", "id": 4, "result": null})
        );
        let e = RpcError::new(-1, "no");
        assert_eq!(
            read(error(None, &e)),
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -1, "message": "no"}})
        );
    }
}
