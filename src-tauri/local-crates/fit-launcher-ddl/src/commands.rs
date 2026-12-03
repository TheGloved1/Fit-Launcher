use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    FUCKINGFAST_SIZE_REGEX,
    functions::{get_all_download_links, parse_size_to_bytes},
    structs::{DirectLink, FUCKINGFAST_DDL_REGEX},
};
use fit_launcher_config::client::dns::CUSTOM_DNS_CLIENT;
use futures::{StreamExt, stream::FuturesUnordered};
use reqwest::{Method, Request};
use specta::specta;
use tauri::Manager;
use tokio::sync::Semaphore;
use tracing::{error, info, warn};

const FLOW_TARGET: &str = "fit_launcher::fuckingfast_flow";

fn safe_url_for_log(raw_url: &str) -> String {
    let without_fragment = raw_url.split('#').next().unwrap_or(raw_url);
    without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment)
        .to_string()
}

fn has_cloudflare_challenge_marker(html: &str) -> bool {
    let body = html.to_ascii_lowercase();
    [
        "just a moment",
        "checking your browser",
        "verify you are human",
        "enable javascript and cookies",
        "enable javascript and cookies to continue",
        "performing security verification",
        "cf-chl-",
        "cf-turnstile",
        "challenge-platform",
        "attention required! | cloudflare",
        "managed challenge",
    ]
    .iter()
    .any(|marker| body.contains(marker))
}

fn normalize_fuckingfast_download_url(raw_url: &str) -> Option<String> {
    let url = raw_url
        .trim_end_matches([')', ']', '}', ';', ','])
        .replace("&amp;", "&");

    if url.starts_with("/dl/") {
        return Some(format!("https://dl.fuckingfast.co{url}"));
    }

    (url.starts_with("https://fuckingfast.co/dl/")
        || url.starts_with("https://dl.fuckingfast.co/dl/"))
    .then_some(url)
}

fn filename_from_link(source_link: &str, direct_url: &str) -> String {
    let fragment_name = source_link
        .split_once('#')
        .map(|(_, fragment)| fragment.trim())
        .filter(|fragment| !fragment.is_empty());
    let url_name = direct_url
        .split('?')
        .next()
        .and_then(|url| url.rsplit('/').next())
        .map(str::trim)
        .filter(|name| !name.is_empty());

    fragment_name
        .or(url_name)
        .unwrap_or("download.bin")
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .unwrap_or("download.bin")
        .to_string()
}

#[tauri::command]
#[specta]
pub async fn extract_fuckingfast_ddl(
    fuckingfast_links: Vec<String>,
) -> Result<Vec<DirectLink>, String> {
    let started = Instant::now();
    info!(
        target: FLOW_TARGET,
        link_count = fuckingfast_links.len(),
        "direct-link extraction command started"
    );
    let mut futures = FuturesUnordered::new();
    // Probe only one part until we know this session can access FuckingFast.
    // Launching every multipart URL at once caused dozens of simultaneous
    // Cloudflare 403 responses, which could rate-limit the same browser
    // session before its verification window even loaded.
    let extraction_limit = Arc::new(Semaphore::new(1));

    for link in fuckingfast_links {
        let extraction_limit = Arc::clone(&extraction_limit);
        let fut = async move {
            let permit = extraction_limit
                .acquire_owned()
                .await
                .map_err(|_| anyhow::anyhow!("FuckingFast extraction was cancelled"))?;
            // The command loop deliberately replenishes permits only after it
            // has inspected this result. This guarantees that a challenge on
            // the probe cannot release a permit and start another request.
            permit.forget();
            let source_url = safe_url_for_log(&link);
            info!(
                target: FLOW_TARGET,
                url = %source_url,
                "starting FuckingFast page extraction"
            );
            let request = Request::new(Method::GET, link.parse()?);
            let mut attempt = 0;
            let (html, header_direct_url) = loop {
                attempt += 1;
                let retry_delay = Duration::from_millis((500 * 2_u64.pow(attempt)).min(4000));
                info!(
                    target: FLOW_TARGET,
                    url = %source_url,
                    attempt,
                    max_attempts = 5,
                    "requesting FuckingFast page"
                );
                let response = CUSTOM_DNS_CLIENT
                    .read()
                    .await
                    .execute(
                        request
                            .try_clone()
                            .ok_or_else(|| anyhow::anyhow!("could not clone request"))?,
                    )
                    .await;

                match response {
                    Err(error) if attempt < 5 => {
                        warn!(
                            target: FLOW_TARGET,
                            url = %source_url,
                            attempt,
                            error = %error,
                            "FuckingFast page request failed; retrying"
                        );
                        warn!(
                            "FuckingFast request failed (attempt {attempt}/5): {error}; retrying"
                        );
                        tokio::time::sleep(retry_delay).await;
                    }
                    Err(error) => {
                        error!(
                            target: FLOW_TARGET,
                            url = %source_url,
                            attempt,
                            error = %error,
                            "FuckingFast page request failed permanently"
                        );
                        return Err(anyhow::anyhow!(
                            "request failed after {attempt} attempt(s): {error}"
                        ));
                    }
                    Ok(response) => {
                        let status = response.status();
                        let has_cf_mitigated = response.headers().get("cf-mitigated").is_some();
                        let server_mentions_cloudflare = response
                            .headers()
                            .get("server")
                            .and_then(|value| value.to_str().ok())
                            .is_some_and(|value| value.to_ascii_lowercase().contains("cloudflare"));
                        info!(
                            target: FLOW_TARGET,
                            url = %source_url,
                            attempt,
                            status = %status,
                            has_cf_mitigated,
                            server_mentions_cloudflare,
                            "FuckingFast page response received"
                        );

                        if status == reqwest::StatusCode::FORBIDDEN
                            && (has_cf_mitigated || server_mentions_cloudflare)
                        {
                            warn!(
                                target: FLOW_TARGET,
                                url = %source_url,
                                "Cloudflare challenge response detected"
                            );
                            return Err(anyhow::anyhow!(
                                "Cloudflare browser challenge required for FuckingFast"
                            ));
                        }

                        if !status.is_success() && attempt < 5 {
                            warn!(
                                target: FLOW_TARGET,
                                url = %source_url,
                                attempt,
                                status = %status,
                                "FuckingFast returned a retryable HTTP status"
                            );
                            warn!(
                                "FuckingFast returned HTTP {} (attempt {attempt}/5); retrying",
                                status
                            );
                            tokio::time::sleep(retry_delay).await;
                            continue;
                        }

                        if !status.is_success() {
                            error!(
                                target: FLOW_TARGET,
                                url = %source_url,
                                attempt,
                                status = %status,
                                "FuckingFast returned a terminal HTTP status"
                            );
                            return Err(anyhow::anyhow!(
                                "FuckingFast returned HTTP {} after {attempt} attempt(s)",
                                status
                            ));
                        }

                        let header_direct_url = response
                            .headers()
                            .get("hx-redirect")
                            .and_then(|value| value.to_str().ok())
                            .and_then(normalize_fuckingfast_download_url);
                        let body = response
                            .text()
                            .await
                            .map_err(|error| anyhow::anyhow!("response body failed: {error}"))?;
                        let has_cloudflare_reference =
                            body.to_ascii_lowercase().contains("cloudflare");
                        let has_challenge_marker = has_cloudflare_challenge_marker(&body);
                        info!(
                            target: FLOW_TARGET,
                            url = %source_url,
                            attempt,
                            body_bytes = body.len(),
                            has_download_endpoint = body.to_ascii_lowercase().contains("/dl/"),
                            has_cloudflare_reference,
                            has_challenge_marker,
                            has_hx_redirect = header_direct_url.is_some(),
                            "FuckingFast page body read"
                        );

                        // Cloudflare can serve its challenge as HTTP 200 rather
                        // than 403. Treat the challenge document as a distinct
                        // result so the frontend opens the browser verifier
                        // instead of reporting a misleading missing-link error.
                        if has_challenge_marker {
                            warn!(
                                target: FLOW_TARGET,
                                url = %source_url,
                                "Cloudflare challenge document detected in successful response"
                            );
                            return Err(anyhow::anyhow!(
                                "Cloudflare browser challenge required for FuckingFast"
                            ));
                        }
                        break (body, header_direct_url);
                    }
                }
            };

            if html.to_lowercase().contains("rate limit") {
                warn!(target: FLOW_TARGET, url = %source_url, "FuckingFast rate limit marker detected");
                return Err(anyhow::anyhow!("FuckingFast rate limit reached"));
            }
            if html.contains("File Not Found Or Deleted") {
                warn!(target: FLOW_TARGET, url = %source_url, "FuckingFast missing-file marker detected");
                return Err(anyhow::anyhow!("FuckingFast file is missing or deleted"));
            }

            let normalized_html = html.replace("\\/", "/");
            let url = header_direct_url
                .or_else(|| {
                    FUCKINGFAST_DDL_REGEX
                        .captures(&normalized_html)
                        .and_then(|captures| captures.get(1))
                        .and_then(|match_| normalize_fuckingfast_download_url(match_.as_str()))
                })
                .ok_or_else(|| {
                    warn!(
                        target: FLOW_TARGET,
                        url = %source_url,
                        body_bytes = html.len(),
                        "FuckingFast page did not contain a direct download URL"
                    );
                    anyhow::anyhow!("page did not contain a direct download URL")
                })?;
            let size = FUCKINGFAST_SIZE_REGEX
                .captures(&html)
                .map(|captures| {
                    let number = captures.get(1).map(|match_| match_.as_str()).unwrap_or("0");
                    let unit = captures.get(2).map(|match_| match_.as_str()).unwrap_or("B");
                    parse_size_to_bytes(number, unit)
                })
                .unwrap_or(0);

            info!(
                target: FLOW_TARGET,
                source_url = %source_url,
                direct_url = %safe_url_for_log(&url),
                size_bytes = size,
                "FuckingFast direct link extracted"
            );

            Ok::<DirectLink, anyhow::Error>(DirectLink {
                filename: filename_from_link(&link, &url),
                url,
                size,
            })
        };
        futures.push(fut);
    }

    let mut results = Vec::new();
    let mut first_error = None;
    let mut probe_completed = false;

    while let Some(result) = futures.next().await {
        match result {
            Ok(link) => {
                results.push(link);
                if !probe_completed {
                    probe_completed = true;
                    extraction_limit.add_permits(4);
                    info!(
                        target: FLOW_TARGET,
                        max_concurrency = 4,
                        "FuckingFast access probe succeeded; starting bounded batch extraction"
                    );
                } else {
                    extraction_limit.add_permits(1);
                }
            }
            Err(error) => {
                error!(target: FLOW_TARGET, error = %error, "failed to extract a FuckingFast direct link");
                let message = error.to_string();
                if message.contains("Cloudflare browser challenge")
                    || message.contains("rate limit")
                {
                    warn!(
                        target: FLOW_TARGET,
                        remaining_count = futures.len(),
                        "stopping FuckingFast extraction before additional requests are sent"
                    );
                    return Err(message);
                }
                first_error.get_or_insert(message);
                if !probe_completed {
                    probe_completed = true;
                    extraction_limit.add_permits(4);
                } else {
                    extraction_limit.add_permits(1);
                }
            }
        }
    }

    info!(
        target: FLOW_TARGET,
        link_count = results.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "direct-link extraction command finished"
    );
    if results.is_empty() {
        Err(first_error
            .unwrap_or_else(|| "FuckingFast returned no direct download links".to_string()))
    } else {
        Ok(results)
    }
}

/// Open a browser-backed hoster challenge and resolve direct links inside the
/// verified browser context without blocking the Tauri/GTK event loop.
#[tauri::command]
#[specta]
pub async fn solve_fuckingfast_challenge(
    app: tauri::AppHandle,
    links: Vec<String>,
) -> Result<Vec<DirectLink>, String> {
    let started = Instant::now();
    let safe_url = links
        .first()
        .map(|url| safe_url_for_log(url))
        .unwrap_or_default();
    info!(
        target: FLOW_TARGET,
        url = %safe_url,
        link_count = links.len(),
        has_main_window = app.get_webview_window("main").is_some(),
        has_solver_window = app.get_webview_window("hoster_challenge_solver").is_some(),
        "verification-window command entered"
    );

    let source_links = links.clone();
    let result = fit_launcher_scraping::captcha::handle_fuckingfast_challenge(&app, &links)
        .await
        .map(|direct_urls| {
            source_links
                .into_iter()
                .zip(direct_urls)
                .map(|(source_link, url)| DirectLink {
                    filename: filename_from_link(&source_link, &url),
                    url,
                    size: 0,
                })
                .collect::<Vec<_>>()
        })
        .map_err(|error| error.to_string());

    match &result {
        Ok(direct_links) => info!(
            target: FLOW_TARGET,
            url = %safe_url,
            link_count = direct_links.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "verification-window command completed"
        ),
        Err(error) => error!(
            target: FLOW_TARGET,
            url = %safe_url,
            elapsed_ms = started.elapsed().as_millis() as u64,
            error = %error,
            "verification-window command failed"
        ),
    }

    result
}

/// TODO: this isn't workin at all btw
///
#[tauri::command]
#[specta]
pub async fn get_datahoster_links(
    game_link: String,
    datahoster_name: String,
) -> Option<Vec<String>> {
    let started = Instant::now();
    info!(
        target: FLOW_TARGET,
        game_url = %safe_url_for_log(&game_link),
        hoster = %datahoster_name,
        "hoster-link discovery started"
    );
    let all_links = match get_all_download_links(game_link).await {
        Ok(links) => links,
        Err(error) => {
            error!(
                target: FLOW_TARGET,
                error = %error,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "hoster-link discovery failed while scraping game page"
            );
            return None;
        }
    };
    let total_links = all_links.len();
    let datahoster_name = datahoster_name.to_lowercase();
    let filtered_links: Vec<String> = all_links
        .into_iter()
        .filter(|link| link.to_lowercase().contains(&datahoster_name))
        .collect();

    if filtered_links.is_empty() {
        warn!(
            target: FLOW_TARGET,
            hoster = %datahoster_name,
            total_links,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "hoster-link discovery returned no matching links"
        );
        None
    } else {
        info!(
            target: FLOW_TARGET,
            hoster = %datahoster_name,
            matching_links = filtered_links.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "hoster-link discovery completed"
        );
        Some(filtered_links)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FUCKINGFAST_DDL_REGEX, filename_from_link, has_cloudflare_challenge_marker,
        normalize_fuckingfast_download_url,
    };

    #[test]
    fn derives_a_filename_when_the_source_has_no_fragment() {
        assert_eq!(
            filename_from_link(
                "https://fuckingfast.co/file/abc",
                "https://fuckingfast.co/dl/generated-file.bin?token=1"
            ),
            "generated-file.bin"
        );
    }

    #[test]
    fn prefers_the_source_fragment_filename() {
        assert_eq!(
            filename_from_link(
                "https://fuckingfast.co/file/abc#setup.exe",
                "https://fuckingfast.co/dl/generated-id"
            ),
            "setup.exe"
        );
    }

    #[test]
    fn accepts_spacing_and_single_quotes_in_the_hoster_page() {
        let html = "window.open( 'https://fuckingfast.co/dl/generated-id' )";
        assert_eq!(
            FUCKINGFAST_DDL_REGEX
                .captures(html)
                .unwrap()
                .get(1)
                .unwrap()
                .as_str(),
            "https://fuckingfast.co/dl/generated-id"
        );
    }

    #[test]
    fn accepts_relative_download_links_and_normalizes_them() {
        let html = r#"<a href="/dl/generated-id?token=1&amp;part=01">Download</a>"#;
        let raw = FUCKINGFAST_DDL_REGEX
            .captures(html)
            .unwrap()
            .get(1)
            .unwrap()
            .as_str();
        assert_eq!(
            normalize_fuckingfast_download_url(raw).as_deref(),
            Some("https://dl.fuckingfast.co/dl/generated-id?token=1&part=01")
        );
    }

    #[test]
    fn accepts_the_download_subdomain_used_after_verification() {
        let html =
            r#"<script>window.location='https://dl.fuckingfast.co/dl/generated-id'</script>"#;
        let raw = FUCKINGFAST_DDL_REGEX
            .captures(html)
            .unwrap()
            .get(1)
            .unwrap()
            .as_str();
        assert_eq!(
            normalize_fuckingfast_download_url(raw).as_deref(),
            Some("https://dl.fuckingfast.co/dl/generated-id")
        );
    }

    #[test]
    fn accepts_escaped_absolute_download_links() {
        let html = r#"window.open('https:\/\/fuckingfast.co\/dl\/generated-id')"#;
        let normalized_html = html.replace("\\/", "/");
        let raw = FUCKINGFAST_DDL_REGEX
            .captures(&normalized_html)
            .unwrap()
            .get(1)
            .unwrap()
            .as_str();
        assert_eq!(
            normalize_fuckingfast_download_url(raw).as_deref(),
            Some("https://fuckingfast.co/dl/generated-id")
        );
    }

    #[test]
    fn detects_cloudflare_challenges_served_with_http_200() {
        assert!(has_cloudflare_challenge_marker(
            "<title>Just a moment...</title><div id=cf-turnstile></div>"
        ));
    }

    #[test]
    fn does_not_treat_a_normal_download_page_as_a_challenge() {
        assert!(!has_cloudflare_challenge_marker(
            "<html><body><a href='/dl/generated-id'>Download</a></body></html>"
        ));
    }
}
