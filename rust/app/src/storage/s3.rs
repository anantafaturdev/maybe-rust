//! The three requests that the storage needs, signed as Amazon describes it in "Signature Version 4".

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body, http::Response};

use crate::auth::to_hex;
use crate::clock;
use crate::config::Bucket;
use crate::error::{Error, Result};

/// The largest file that is read back, such as an export of many years.
const LARGEST: u64 = 512 * 1024 * 1024;
/// The content is not part of the signature, so that a file does not have to be read twice. TLS protects it.
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

pub fn put(bucket: &Bucket, key: &str, source: &Path) -> Result<()> {
    let file = File::open(source).map_err(|error| Error::from(error).at(source.display()))?;
    let length = file.metadata()?.len();
    let request = Signed::new(bucket, "PUT", key)?;
    let sent = request
        .sign(agent().put(&request.url))
        .header("Content-Length", length.to_string())
        .send(file);
    accepted(sent).map(|_| ())
}

pub fn get(bucket: &Bucket, key: &str) -> Result<Vec<u8>> {
    let request = Signed::new(bucket, "GET", key)?;
    let mut answer = accepted(request.sign(agent().get(&request.url)).call())?;
    answer
        .body_mut()
        .with_config()
        .limit(LARGEST)
        .read_to_vec()
        .map_err(failed)
}

pub fn delete(bucket: &Bucket, key: &str) -> Result<()> {
    let request = Signed::new(bucket, "DELETE", key)?;
    accepted(request.sign(agent().delete(&request.url)).call()).map(|_| ())
}

fn accepted(answer: std::result::Result<Response<Body>, ureq::Error>) -> Result<Response<Body>> {
    let answer = answer.map_err(failed)?;
    match answer.status() {
        status if status.is_success() => Ok(answer),
        status => Err(Error::Message(format!(
            "the file storage answered {}",
            status.as_u16()
        ))),
    }
}

fn failed(error: ureq::Error) -> Error {
    Error::Message(format!("the file storage cannot be reached: {error}"))
}

fn agent() -> Agent {
    // As for prices: ureq has no other choice built in.
    #[expect(deprecated)]
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(ring)
        .build();
    Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        // A redirect would need a signature of its own.
        .max_redirects(0)
        .tls_config(tls)
        .build()
        .into()
}

struct Signed {
    url: String,
    date: String,
    authorization: String,
}

impl Signed {
    fn new(bucket: &Bucket, method: &str, key: &str) -> Result<Self> {
        let endpoint = bucket.endpoint.trim_end_matches('/');
        let host = endpoint
            .split_once("://")
            .map_or(endpoint, |(_, host)| host);
        let path = format!("/{}/{key}", bucket.name);
        let date = amz_date(&clock::timestamp(clock::now()));
        let headers = [
            ("host", host),
            ("x-amz-content-sha256", UNSIGNED),
            ("x-amz-date", &date),
        ];
        let authorization = authorization(bucket, method, &path, &headers, UNSIGNED, &date)?;
        Ok(Self {
            url: format!("{endpoint}{path}"),
            authorization,
            date,
        })
    }

    fn sign<T>(&self, request: ureq::RequestBuilder<T>) -> ureq::RequestBuilder<T> {
        request
            .header("x-amz-content-sha256", UNSIGNED)
            .header("x-amz-date", &self.date)
            .header("Authorization", &self.authorization)
    }
}

/// `2013-05-24 00:00:00.000000` is `20130524T000000Z`.
fn amz_date(timestamp: &str) -> String {
    let kept = timestamp
        .chars()
        .take_while(|&c| c != '.')
        .filter(|&c| c != '-' && c != ':');
    let mut date: String = kept.map(|c| if c == ' ' { 'T' } else { c }).collect();
    date.push('Z');
    date
}

/// The headers must be in the order of their names, in small letters.
fn authorization(
    bucket: &Bucket,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    content_hash: &str,
    date: &str,
) -> Result<String> {
    let lines: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    // The empty line is for a query, which no request here has.
    let request = format!("{method}\n{path}\n\n{lines}\n{names}\n{content_hash}");
    let day = date.get(..8).ok_or("the clock is wrong")?;
    let scope = format!("{day}/{}/s3/aws4_request", bucket.region);
    let text = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        to_hex(&Sha256::digest(request.as_bytes()))
    );
    let mut key = format!("AWS4{}", bucket.secret_key).into_bytes();
    for part in [day, &bucket.region, "s3", "aws4_request"] {
        key = hmac(&key, part)?;
    }
    Ok(format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={names},Signature={}",
        bucket.access_key,
        to_hex(&hmac(&key, &text)?)
    ))
}

fn hmac(key: &[u8], text: &str) -> Result<Vec<u8>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| "a key of no use")?;
    mac.update(text.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of a GET request in Amazon's documentation of the signature.
    #[test]
    fn signs_as_amazon_does() {
        let bucket = Bucket {
            service: "amazon".into(),
            endpoint: "https://examplebucket.s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            name: "examplebucket".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let headers = [
            ("host", "examplebucket.s3.amazonaws.com"),
            ("range", "bytes=0-9"),
            ("x-amz-content-sha256", empty),
            ("x-amz-date", "20130524T000000Z"),
        ];
        let signed = authorization(
            &bucket,
            "GET",
            "/test.txt",
            &headers,
            empty,
            "20130524T000000Z",
        );
        assert_eq!(
            signed.unwrap(),
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,\
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,\
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        assert_eq!(amz_date("2013-05-24 00:00:00.000000"), "20130524T000000Z");
    }
}
