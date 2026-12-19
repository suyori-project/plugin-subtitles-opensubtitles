//! Redeem one provider file ID, then read the temporary link without any API credentials.
use reqwest::header::{CONTENT_TYPE, LOCATION};
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};
use suyori_contracts::suyori::plugin::v1::FetchSubtitleResponse;
use tokio::{net::lookup_host, time::timeout};
use url::Url;

use crate::client::{
    OpenSubtitlesError as Error, Provider, bounded_body, http_builder, status_to_error, upstream,
};
use crate::rate::record_download_quota;

impl Provider {
    pub(crate) async fn fetch(&self, file_id: u64) -> Result<FetchSubtitleResponse, Error> {
        let dl: DownloadResponseDto = self
            .api(
                "download",
                None,
                Some(serde_json::json!({"file_id":file_id})),
            )
            .await?;
        record_download_quota(&dl, &self.limits).await;
        let url = Url::parse(&dl.link).map_err(|_| upstream("invalid subtitle link"))?;
        timeout(
            self.config.request_timeout,
            self.read_link(url, dl.file_name),
        )
        .await
        .map_err(|_| upstream("subtitle download timed out"))?
    }

    async fn read_link(
        &self,
        mut url: Url,
        file_name: Option<String>,
    ) -> Result<FetchSubtitleResponse, Error> {
        for _ in 0..=3 {
            let target = destination(&self.api, &url)?;
            let mut builder = http_builder(&self.config)?;
            if let Target::Cdn(host) = target {
                let addresses: Vec<SocketAddr> = lookup_host((host, 443))
                    .await
                    .map_err(|_| upstream("subtitle DNS lookup failed"))?
                    .collect();
                // Validate every result and pin these very addresses for this connection.
                if addresses.is_empty() || !addresses.iter().all(|addr| public_ip(addr.ip())) {
                    return Err(upstream("unsafe subtitle destination"));
                }
                builder = builder.resolve_to_addrs(host, &addresses);
            }
            let resp = builder
                .build()
                .map_err(|_| upstream("subtitle client initialization failed"))?
                .get(url.clone())
                .send()
                .await
                .map_err(|_| upstream("subtitle download failed"))?;
            if resp.status().is_redirection() {
                url = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|loc| loc.to_str().ok())
                    .and_then(|path| url.join(path).ok())
                    .ok_or_else(|| upstream("invalid subtitle redirect"))?;
                continue;
            }
            if !resp.status().is_success() {
                return Err(status_to_error(resp.status(), "subtitle download"));
            }
            let mime = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if matches!(
                mime.as_str(),
                "text/html" | "application/json" | "application/xhtml+xml"
            ) {
                return Err(upstream("unexpected subtitle content type"));
            }
            let payload = bounded_body(resp, self.config.max_payload_bytes).await?;
            if payload.is_empty() {
                return Err(upstream("empty subtitle response"));
            }
            let format = file_name
                .as_deref()
                .and_then(infer_format_from_filename)
                .or_else(|| infer_format_from_filename(url.path()))
                .unwrap_or_else(|| "srt".to_owned());
            let content_type = content_type_for_format(&format)
                .unwrap_or("application/octet-stream")
                .to_owned();
            return Ok(FetchSubtitleResponse {
                format,
                content_type,
                payload,
                ..Default::default()
            });
        }
        Err(upstream("too many subtitle redirects"))
    }
}

#[derive(Debug, PartialEq)]
enum Target<'a> {
    LocalMirror,
    Cdn(&'a str),
}

fn destination<'a>(api: &Url, url: &'a Url) -> Result<Target<'a>, Error> {
    let unsafe_target = || upstream("unsafe subtitle destination");
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(unsafe_target());
    }
    let host = url.host_str().ok_or_else(unsafe_target)?;
    // The only private destination permitted is the exact local API origin
    // explicitly configured for an operator's mirror, including scheme and port.
    if api.origin() == url.origin()
        && match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(name)) => !name.contains('.'),
            _ => false,
        }
    {
        return Ok(Target::LocalMirror);
    }
    if url.scheme() != "https"
        || url.port().is_some()
        || !(host == "opensubtitles.com" || host.ends_with(".opensubtitles.com"))
    {
        return Err(unsafe_target());
    }
    Ok(Target::Cdn(host))
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && (b == 0 && c == 0 || b == 88 && c == 99))
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(ip) => {
            // Globally routed unicast only, excluding special-use, documentation and 6to4 prefixes.
            let [a, b, ..] = ip.segments();
            (0x2000..0x4000).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

pub(crate) fn infer_format_from_filename(name: &str) -> Option<String> {
    let ext = name
        .rsplit('.')
        .next()
        .filter(|e| *e != name)
        .map(|e| e.trim().to_ascii_lowercase())?;
    match ext.as_str() {
        "webvtt" => Some("vtt".to_owned()),
        "srt" | "ass" | "ssa" | "vtt" | "sub" | "smi" | "mpl" | "dfxp" | "ttml" => Some(ext),
        _ => None,
    }
}

fn content_type_for_format(format: &str) -> Option<&'static str> {
    match format {
        "srt" => Some("application/x-subrip"),
        "vtt" => Some("text/vtt; charset=utf-8"),
        "ass" | "ssa" => Some("text/x-ssa; charset=utf-8"),
        "sub" | "smi" | "mpl" => Some("text/plain; charset=utf-8"),
        "ttml" | "dfxp" => Some("application/ttml+xml"),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct DownloadResponseDto {
    link: String,
    file_name: Option<String>,
    pub(crate) requests: Option<u32>,
    pub(crate) remaining: Option<u32>,
    pub(crate) reset_time_utc: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdn_and_mirror_require_valid_destinations() {
        let api = Url::parse("https://api.opensubtitles.com/api/v1/").unwrap();
        let local = Url::parse("http://127.0.0.1:4000/api/v1/").unwrap();
        for raw in [
            "http://www.opensubtitles.com/file",
            "https://www.opensubtitles.com:8443/file",
            "https://cdn.opensubtitles.com.example.org/file",
            "https://evilopensubtitles.com/file",
            "https://user@www.opensubtitles.com/file",
            "https://127.0.0.1/file",
            "http://127.0.0.1:4001/file",
            "http://[::1]/file",
            "file:///etc/hosts",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(destination(&api, &url).is_err());
            assert!(destination(&local, &url).is_err());
        }
        assert_eq!(
            destination(
                &api,
                &Url::parse("https://www.opensubtitles.com/file").unwrap()
            )
            .unwrap(),
            Target::Cdn("www.opensubtitles.com")
        );
        let url = Url::parse("http://127.0.0.1:4000/file").unwrap();
        assert_eq!(destination(&local, &url).unwrap(), Target::LocalMirror);
        assert!(destination(&api, &url).is_err());
    }

    #[test]
    fn private_and_non_routed_dns_answers_are_denied() {
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.0.2",
            "100.64.0.1",
            "169.254.169.254",
            "198.18.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "::1",
            "::",
            "fe80::123",
            "fc00::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::1",
            "2001:db8::1",
            "ff00::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("1.1.1.1".parse().unwrap()));
        assert!(public_ip("2606:4700:4700::1111".parse().unwrap()));
    }
}
