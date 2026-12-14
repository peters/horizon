use super::{APP_API, Duration, Problem, ProviderAuthorization, TEST_HUB, UNKNOWN, Value};
use ureq::{
    Agent, Body, SendBody,
    http::{HeaderValue, Response},
};

pub(super) struct Client<'a>(pub(super) &'a ProviderAuthorization);

fn agent(seconds: u64) -> Agent {
    Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into()
}

fn reply(response: Result<Response<Body>, ureq::Error>, allow_missing: bool) -> Result<Value, Problem> {
    let mut response = response.map_err(|_| UNKNOWN)?;
    let status = response.status();
    if !(status.is_success() || allow_missing && status.as_u16() == 404) {
        return Err(UNKNOWN);
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|_| UNKNOWN)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| UNKNOWN)?;
    if !status.is_success() && value["value"]["error"] != "no such element" {
        return Err(UNKNOWN);
    }
    Ok(value)
}

impl Client<'_> {
    fn header(&self) -> Result<HeaderValue, Problem> {
        let mut value = HeaderValue::from_str(self.0.header_value()).map_err(|_| UNKNOWN)?;
        value.set_sensitive(true);
        Ok(value)
    }

    pub(super) fn get(&self, url: &str) -> Result<Value, Problem> {
        reply(agent(10).get(url).header("Authorization", self.header()?).call(), false)
    }

    pub(super) fn post(&self, url: &str, body: &Value, seconds: u64) -> Result<Value, Problem> {
        let bytes = serde_json::to_vec(body).map_err(|_| UNKNOWN)?;
        reply(
            agent(seconds)
                .post(url)
                .header("Authorization", self.header()?)
                .header("Content-Type", "application/json")
                .send(bytes.as_slice()),
            url.ends_with("/element"),
        )
    }

    pub(super) fn upload(&self, boundary: &str, total: u64, data: &mut dyn std::io::Read) -> Result<Value, Problem> {
        reply(
            agent(300)
                .post(format!("{APP_API}/upload"))
                .header("Authorization", self.header()?)
                .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                .header("Content-Length", total.to_string())
                .send(SendBody::from_reader(data)),
            false,
        )
    }

    pub(super) fn end(&self, session: &str) {
        if let Ok(header) = self.header() {
            let _ = agent(15)
                .delete(format!("{TEST_HUB}/session/{session}"))
                .header("Authorization", header)
                .call();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_test_only_treats_the_exact_missing_element_reply_as_a_miss() {
        let check = |code: u16, body: &str, element: bool| {
            let response = Response::builder()
                .status(code)
                .body(Body::builder().data(body.as_bytes().to_vec()))
                .expect("reply");
            reply(Ok(response), element)
        };
        let missing = r#"{"value":{"error":"no such element"}}"#;
        assert!(check(404, missing, true).is_ok());
        assert_eq!(check(404, missing, false), Err(UNKNOWN));
        assert_eq!(
            check(404, r#"{"value":{"error":"invalid session id"}}"#, true),
            Err(UNKNOWN)
        );
        assert_eq!(check(307, missing, true), Err(UNKNOWN));
        assert_eq!(check(200, "bad response", true), Err(UNKNOWN));
        assert_eq!(
            check(200, &format!("[{}]", " ".repeat(1024 * 1024)), false),
            Err(UNKNOWN)
        );
        assert_eq!(check(200, "{}", false), Ok(serde_json::json!({})));
    }
}
