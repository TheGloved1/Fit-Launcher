//! DDOS-Guard captcha bypass handling.

use fit_launcher_config::client::{
    cookies::{Cookie, Cookies},
    dns::{CUSTOM_DNS_CLIENT, HOSTER_CHALLENGE_USER_AGENT, build_dns_client},
};
use std::{
    sync::{Arc, LazyLock, Mutex},
    time::Instant,
};
use tauri::{Manager, Url, WindowEvent, webview::PageLoadEvent};
use time::format_description::well_known::Rfc2822;
use tokio::{
    sync::oneshot,
    time::{Duration, timeout},
};
use tracing::{error, info, warn};

#[cfg(target_os = "linux")]
use webkit2gtk::{
    CookieAcceptPolicy, CookieManagerExt, WebContextExt as WebKitWebContextExt, WebViewExt,
};

use crate::errors::ScrapingError;

const FLOW_TARGET: &str = "fit_launcher::fuckingfast_flow";
const DDL_PART_ERROR_TITLE_PREFIX: &str = "Fit Launcher DDL Error:";
const DDL_RESULTS_COMPLETE_TITLE: &str = "Fit Launcher DDL Complete";

fn safe_url_for_log(url: &Url) -> String {
    format!(
        "{}://{}{}",
        url.scheme(),
        url.host_str().unwrap_or("<no-host>"),
        url.path()
    )
}

fn is_target_host_or_subdomain(url: &Url, target_host: &str) -> bool {
    url.host_str()
        .is_some_and(|host| host == target_host || host.ends_with(&format!(".{target_host}")))
}

fn browser_direct_download_url(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    ((host == "fuckingfast.co" || host == "dl.fuckingfast.co") && url.path().starts_with("/dl/"))
        .then(|| url.to_string())
}

async fn update_client_cookies(new_cookies: Vec<Cookie>) -> Result<(), ScrapingError> {
    info!(
        target: FLOW_TARGET,
        cookie_count = new_cookies.len(),
        "persisting browser verification cookies"
    );
    Cookies(new_cookies)
        .save()
        .map_err(|error| ScrapingError::CookieError(error.to_string()))?;
    *CUSTOM_DNS_CLIENT.write().await = build_dns_client();
    info!(target: FLOW_TARGET, "HTTP client rebuilt after browser verification");
    Ok(())
}

static CHALLENGE_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

// The remote challenge can take a moment to create its document. Give the
// user a dark, actionable surface immediately instead of showing a blank
// white WebKit window when the hoster page or its challenge script is blocked.
// The banner removes itself as soon as the page has real text content.
const CHALLENGE_INITIALIZATION_SCRIPT: &str = r#"
(() => {
  const statusId = 'fit-launcher-verification-status';
  const completedTitle = 'Fit Launcher Verification Complete';
  const challengeMarkers = /just a moment|checking your browser|verify you are human|enable javascript and cookies|performing security verification/i;
  let challengeSeen = false;
  let downloadActionObserved = false;
  const renderStatus = () => {
    document.documentElement.style.backgroundColor = '#10151c';
    document.documentElement.style.color = '#e5e7eb';

    if (!document.body) {
      window.setTimeout(renderStatus, 16);
      return;
    }

    document.body.style.backgroundColor = '#10151c';
    document.body.style.color = '#e5e7eb';
    document.body.style.minHeight = '100vh';

    if (!document.getElementById(statusId)) {
      const status = document.createElement('div');
      status.id = statusId;
      status.textContent = 'Loading website verification… If this window stays blank, close it and try again.';
      Object.assign(status.style, {
        position: 'fixed',
        left: '16px',
        right: '16px',
        bottom: '16px',
        zIndex: '2147483647',
        padding: '12px 16px',
        borderRadius: '8px',
        background: 'rgba(15, 23, 42, 0.96)',
        color: '#e5e7eb',
        font: '14px sans-serif',
        textAlign: 'center',
        boxShadow: '0 8px 30px rgba(0, 0, 0, 0.35)'
      });
      document.body.appendChild(status);
    }

    window.setTimeout(() => {
      const status = document.getElementById(statusId);
      if (!status || !document.body) return;
      const pageText = Array.from(document.body.childNodes)
        .filter((node) => node !== status)
        .map((node) => node.textContent || '')
        .join(' ')
        .trim();
      if (pageText.length > 20) status.remove();
    }, 1500);
  };

  const detectCompletedChallenge = () => {
    if (!document.body) return;
    const pageText = (document.body.innerText || '').trim();
    const pageTitle = document.title || '';
    const challengeDocument = challengeMarkers.test(`${window.location.href} ${pageTitle} ${pageText}`);
    if (challengeDocument) {
      challengeSeen = true;
      return;
    }
    // Do not treat the ordinary FuckingFast file page as a completed
    // challenge. It often contains a Download button that the user must
    // click first; extracting immediately here closes the window before that
    // action can create the verified /dl/ navigation.
    if (pageText.length > 20 && (challengeSeen || downloadActionObserved)) {
      if (typeof window.__fitLauncherOnAccessReady === 'function' && window.__fitLauncherOnAccessReady()) {
        return;
      }
      document.title = completedTitle;
    }
  };

  renderStatus();
  document.addEventListener('DOMContentLoaded', renderStatus, { once: true });
  document.addEventListener('click', (event) => {
    const target = event.target instanceof Element
      ? event.target.closest('a,button,input[type="submit"],form')
      : null;
    if (!target) return;
    const actionText = `${target.textContent || ''} ${target.getAttribute('href') || ''} ${target.getAttribute('action') || ''}`;
    if (/download|get link|continue|free/i.test(actionText)) {
      downloadActionObserved = true;
      window.setTimeout(detectCompletedChallenge, 900);
    }
  }, true);
  window.setInterval(detectCompletedChallenge, 750);
})();
"#;

const CHALLENGE_COMPLETE_TITLE: &str = "Fit Launcher Verification Complete";

#[cfg(target_os = "linux")]
fn enable_verification_cookies(win: &tauri::WebviewWindow) -> Result<(), ScrapingError> {
    info!(
        target: FLOW_TARGET,
        label = ?win.label(),
        "configuring WebKit cookie policy for verification"
    );
    win.with_webview(|platform_webview| {
        let webview = platform_webview.inner();
        if let Some(context) = webview.web_context()
            && let Some(cookie_manager) = context.cookie_manager()
        {
            // WebKitGTK commonly defaults to rejecting third-party cookies.
            // Cloudflare's challenge iframe uses challenges.cloudflare.com and
            // cannot persist its clearance state under that policy, causing
            // the verification checkbox to reload forever.
            cookie_manager.set_accept_policy(CookieAcceptPolicy::Always);
        } else {
            warn!(target: FLOW_TARGET, "WebKit cookie manager was unavailable");
        }
    })
    .map_err(|error| {
        error!(
            target: FLOW_TARGET,
            label = ?win.label(),
            error = %error,
            "failed to configure WebKit cookie policy"
        );
        ScrapingError::WindowError(error.to_string())
    })
}

#[cfg(not(target_os = "linux"))]
fn enable_verification_cookies(_win: &tauri::WebviewWindow) -> Result<(), ScrapingError> {
    Ok(())
}

async fn handle_browser_challenge(
    app: &tauri::AppHandle,
    url: &str,
    title: &str,
    cookie_names: &[&str],
    close_on_completion: bool,
    required_cookie_name: Option<&str>,
    browser_extraction_links: &[String],
) -> Result<Vec<String>, ScrapingError> {
    let started = Instant::now();
    let attempt_id = format!("ff-{:016x}", rand::random::<u64>());
    info!(
        target: FLOW_TARGET,
        attempt_id,
        url = %url.split('?').next().unwrap_or(url).split('#').next().unwrap_or(url),
        title,
        requested_cookie_names = cookie_names.len(),
        close_on_completion,
        required_cookie_name,
        "browser challenge flow entered"
    );
    let target_url = Url::parse(url).map_err(|e| ScrapingError::UrlParseError(e.to_string()))?;
    let target_host = target_url
        .host_str()
        .ok_or_else(|| ScrapingError::UrlParseError("URL has no host".to_string()))?
        .to_string();
    let safe_target_url = safe_url_for_log(&target_url);
    let browser_extraction_script = if browser_extraction_links.is_empty() {
        String::new()
    } else {
        let sources = serde_json::to_string(browser_extraction_links)
            .map_err(|error| ScrapingError::WindowError(error.to_string()))?;
        format!(
            r#"
(() => {{
  const sources = {sources};
  window.__fitLauncherOnAccessReady = () => {{
    if (window.__fitLauncherExtractionStarted) return true;
    window.__fitLauncherExtractionStarted = true;

    const normalizeDirect = (raw, base) => {{
      if (!raw) return null;
      try {{
        const candidate = new URL(String(raw).replaceAll('&amp;', '&'), base);
        if ((candidate.hostname === 'fuckingfast.co' || candidate.hostname === 'dl.fuckingfast.co') && candidate.pathname.startsWith('/dl/')) {{
          return candidate.href;
        }}
      }} catch (_) {{}}
      return null;
    }};

    const resolveSource = async (source) => {{
      const pageUrl = source.split('#')[0];
      const pageResponse = await fetch(pageUrl, {{ credentials: 'include', cache: 'no-store' }});
      if (!pageResponse.ok) throw new Error(`page returned HTTP ${{pageResponse.status}}`);
      const responseDirect = normalizeDirect(pageResponse.url, pageUrl) || normalizeDirect(pageResponse.headers.get('HX-Redirect'), pageUrl);
      if (responseDirect) return responseDirect;
      const html = await pageResponse.text();
      const documentCopy = new DOMParser().parseFromString(html, 'text/html');
      const staticDirect = Array.from(documentCopy.querySelectorAll('a[href], [data-url], [data-href]'))
        .map((element) => element.getAttribute('href') || element.getAttribute('data-url') || element.getAttribute('data-href'))
        .map((value) => normalizeDirect(value, pageUrl))
        .find(Boolean);
      if (staticDirect) return staticDirect;
      const textMatch = html.replaceAll('\\/', '/').match(/(?:https:\/\/(?:dl\.)?fuckingfast\.co)?\/dl\/[^\\s"'<>]+/i);
      const textDirect = normalizeDirect(textMatch && textMatch[0], pageUrl);
      if (textDirect) return textDirect;
      const trigger = documentCopy.querySelector('[hx-post]');
      const postPath = trigger && trigger.getAttribute('hx-post');
      if (!postPath) throw new Error('download action was not found');

      const postUrl = new URL(postPath, pageUrl).href;
      const directResponse = await fetch(postUrl, {{
        method: 'POST',
        credentials: 'include',
        headers: {{
          'HX-Request': 'true',
          'HX-Current-URL': pageUrl
        }}
      }});
      if (!directResponse.ok) throw new Error(`download action returned HTTP ${{directResponse.status}}`);
      const direct = normalizeDirect(directResponse.headers.get('HX-Redirect'), postUrl);
      if (!direct) {{
        throw new Error('download redirect was not returned');
      }}
      return direct;
    }};

    (async () => {{
      // Resolve sequentially. Each direct URL is offered as a navigation and
      // captured by Tauri's native on_navigation callback, avoiding the
      // document-title length limit that truncated signed URLs.
      for (let index = 0; index < sources.length; index += 1) {{
        try {{
          const direct = await resolveSource(sources[index]);
          window.location.assign(direct);
          await new Promise((resolve) => window.setTimeout(resolve, 180));
        }} catch (error) {{
          const reason = String(error && error.message ? error.message : error).slice(0, 160);
          document.title = {error_prefix:?} + index + ':' + reason;
          await new Promise((resolve) => window.setTimeout(resolve, 120));
        }}
      }}
      document.title = {complete_title:?};
    }})().catch((error) => {{
      document.title = {error_prefix:?} + '0:' + String(error).slice(0, 160);
      window.setTimeout(() => {{ document.title = {complete_title:?}; }}, 100);
    }});

    return true;
  }};
}})();
"#,
            error_prefix = DDL_PART_ERROR_TITLE_PREFIX,
            complete_title = DDL_RESULTS_COMPLETE_TITLE,
        )
    };
    let initialization_script =
        format!("{CHALLENGE_INITIALIZATION_SCRIPT}\n{browser_extraction_script}");
    info!(
        target: FLOW_TARGET,
        host = %target_host,
        target_url = %safe_target_url,
        "browser challenge URL parsed"
    );

    // If a previous attempt left a hidden or unfocused window behind, make it
    // visible and focus it instead of waiting on a lock that the user cannot
    // see. This is also the recovery path for an interrupted frontend call.
    if let Some(existing) = app.get_webview_window("hoster_challenge_solver") {
        warn!(target: FLOW_TARGET, "verification window already exists; showing and focusing it");
        let _ = existing.show();
        let _ = existing.set_focus();
        return Err(ScrapingError::WindowError(
            "A browser verification window is already open".to_string(),
        ));
    }

    // Only one browser challenge may be active at a time. This prevents a
    // batch of hoster parts from opening many windows and racing cookie reads.
    info!(target: FLOW_TARGET, "waiting for browser challenge lock");
    let _challenge_guard = CHALLENGE_LOCK.lock().await;
    info!(target: FLOW_TARGET, "browser challenge lock acquired");

    // Re-check after acquiring the lock. Another request may have created the
    // verifier between the first check and lock acquisition; do not attempt a
    // second window with the same label or leave the caller waiting on a
    // window it cannot see.
    if let Some(existing) = app.get_webview_window("hoster_challenge_solver") {
        warn!(
            target: FLOW_TARGET,
            "verification window appeared while waiting for the lock; showing and focusing it"
        );
        let _ = existing.show();
        let _ = existing.set_focus();
        return Err(ScrapingError::WindowError(
            "A browser verification window is already open".to_string(),
        ));
    }

    // WebKitGTK contexts share their cookie policy. Set this on the existing
    // app webview before creating the remote challenge so the first request
    // cannot race the policy update.
    if let Some(main_window) = app.get_webview_window("main") {
        info!(target: FLOW_TARGET, "configuring cookies on the main window before opening verifier");
        enable_verification_cookies(&main_window)?;

        // This flow is reached only after the HTTP client proved that the
        // existing clearance no longer works. Clear it through the existing
        // shared WebKit context before constructing the remote verifier, so
        // the verifier's very first request starts a clean challenge session.
        if let Some(required_cookie_name) = required_cookie_name {
            let stale_cookies =
                main_window
                    .cookies_for_url(target_url.clone())
                    .map_err(|error| {
                        error!(
                            target: FLOW_TARGET,
                            error = %error,
                            "could not inspect existing verification cookies"
                        );
                        ScrapingError::CookieError(error.to_string())
                    })?;
            let mut removed_count = 0usize;
            for cookie in stale_cookies
                .into_iter()
                .filter(|cookie| cookie.name() == required_cookie_name)
            {
                main_window.delete_cookie(cookie).map_err(|error| {
                    error!(
                        target: FLOW_TARGET,
                        cookie_name = required_cookie_name,
                        error = %error,
                        "could not remove stale verification cookie"
                    );
                    ScrapingError::CookieError(error.to_string())
                })?;
                removed_count += 1;
            }
            info!(
                target: FLOW_TARGET,
                cookie_name = required_cookie_name,
                removed_count,
                "removed stale browser verification cookies before window creation"
            );
        }
    } else {
        warn!(target: FLOW_TARGET, "main window was not found before opening verifier");
    }

    info!(
        target: FLOW_TARGET,
        target_url = %safe_target_url,
        "building visible verification window"
    );
    let target_page_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let target_page_finished_for_callback = Arc::clone(&target_page_finished);
    let target_page_finished_for_navigation = Arc::clone(&target_page_finished);
    let target_page_ready_for_title = Arc::clone(&target_page_finished);
    let target_host_for_callback = target_host.clone();
    let browser_parts = Arc::new(Mutex::new(vec![
        None::<Result<String, String>>;
        browser_extraction_links.len()
    ]));
    let browser_parts_for_navigation = Arc::clone(&browser_parts);
    let browser_parts_for_title = Arc::clone(&browser_parts);
    let browser_results = Arc::new(Mutex::new(None::<Result<Vec<String>, String>>));
    let browser_results_for_title = Arc::clone(&browser_results);
    let browser_results_for_navigation = Arc::clone(&browser_results);
    let app_for_navigation = app.clone();
    let expected_part_count = browser_extraction_links.len();
    let win = tauri::WebviewWindowBuilder::new(
        app,
        "hoster_challenge_solver",
        tauri::WebviewUrl::External(target_url.clone()),
    )
    .title(title)
    .inner_size(1100.0, 760.0)
    .center()
    .background_color((16, 21, 28, 255).into())
    .visible(true)
    .focused(true)
    .user_agent(HOSTER_CHALLENGE_USER_AGENT)
    .initialization_script(&initialization_script)
    .on_navigation(move |url| {
        if let Some(direct_url) = browser_direct_download_url(url) {
            let mut all_parts_captured = false;
            let mut parsed_result = None;
            if let Ok(mut parts) = browser_parts_for_navigation.lock() {
                if parts.iter().flatten().any(|part| {
                    part.as_ref().is_ok_and(|existing| existing == &direct_url)
                }) {
                    info!(
                        target: FLOW_TARGET,
                        url = %safe_url_for_log(url),
                        "ignored duplicate browser direct-link navigation"
                    );
                    return false;
                }
                if let Some((index, slot)) = parts
                    .iter_mut()
                    .enumerate()
                    .find(|(_, part)| part.is_none())
                {
                    *slot = Some(Ok(direct_url));
                    info!(
                        target: FLOW_TARGET,
                        part_index = index,
                        url = %safe_url_for_log(url),
                        "captured browser direct-link navigation"
                    );
                    all_parts_captured = expected_part_count > 0 && parts.iter().all(Option::is_some);
                    if all_parts_captured {
                        parsed_result = Some(
                            parts
                                .iter()
                                .enumerate()
                                .map(|(index, part)| {
                                    part.clone().unwrap_or_else(|| {
                                        Err(format!(
                                            "FuckingFast part {} did not return a result",
                                            index + 1
                                        ))
                                    })
                                })
                                .collect::<Result<Vec<_>, _>>(),
                        );
                    }
                } else {
                    warn!(
                        target: FLOW_TARGET,
                        url = %safe_url_for_log(url),
                        "browser produced more direct links than expected"
                    );
                }
            }
            if all_parts_captured {
                if let Some(parsed_result) = parsed_result
                    && let Ok(mut result) = browser_results_for_navigation.lock()
                {
                    *result = Some(parsed_result);
                }
                target_page_finished_for_navigation
                    .store(true, std::sync::atomic::Ordering::Release);
                info!(
                    target: FLOW_TARGET,
                    expected_part_count,
                    "all browser direct links captured; closing verifier"
                );
                if let Some(window) = app_for_navigation.get_webview_window("hoster_challenge_solver") {
                    let _ = window.close();
                }
            }
            // Do not let WebKit replace the verifier with a binary download.
            return false;
        }
        info!(
            target: FLOW_TARGET,
            url = %safe_url_for_log(url),
            "verification window navigation"
        );
        true
    })
    .on_page_load(move |_, payload| {
        let page_url = payload.url();
        if payload.event() == PageLoadEvent::Finished
            && is_target_host_or_subdomain(page_url, &target_host_for_callback)
        {
            target_page_finished_for_callback.store(true, std::sync::atomic::Ordering::Release);
        }
        info!(
            target: FLOW_TARGET,
            url = %safe_url_for_log(page_url),
            event = ?payload.event(),
            "verification window page load event"
        );
    })
    .on_document_title_changed(move |window, title| {
        if let Some(payload) = title.strip_prefix(DDL_PART_ERROR_TITLE_PREFIX) {
            info!(
                target: FLOW_TARGET,
                payload_bytes = payload.len(),
                "verification window returned one bounded extraction error"
            );
            if let Some((index, reason)) = payload.split_once(':')
                && let Ok(index) = index.parse::<usize>()
                && let Ok(mut parts) = browser_parts_for_title.lock()
                && let Some(slot) = parts.get_mut(index)
            {
                *slot = Some(Err(format!(
                    "FuckingFast part {} failed: {}",
                    index + 1,
                    reason.chars().take(160).collect::<String>()
                )));
            }
            return;
        }
        if title == DDL_RESULTS_COMPLETE_TITLE {
            let parsed = browser_parts_for_title
                .lock()
                .map_err(|_| "Browser extraction result lock was poisoned".to_string())
                .and_then(|parts| {
                    parts
                        .iter()
                        .enumerate()
                        .map(|(index, part)| {
                            part.clone().unwrap_or_else(|| {
                                Err(format!("FuckingFast part {} did not return a result", index + 1))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()
                });
            if let Ok(mut slot) = browser_results_for_title.lock() {
                *slot = Some(parsed);
            }
            target_page_ready_for_title.store(true, std::sync::atomic::Ordering::Release);
            info!(target: FLOW_TARGET, "browser-context direct-link extraction completed; closing verifier");
            let _ = window.close();
            return;
        }
        info!(target: FLOW_TARGET, title = %title, "verification window title changed");
        if title == CHALLENGE_COMPLETE_TITLE {
            // The initialization script only assigns this title after the
            // page has meaningful content and no challenge markers. Treat it
            // as ready even when WebKit omits the final Finished event.
            target_page_ready_for_title.store(true, std::sync::atomic::Ordering::Release);
            if close_on_completion {
                info!(
                    target: FLOW_TARGET,
                    "verification window reached the normal file page; closing verifier"
                );
                let _ = window.close();
            } else {
                info!(
                    target: FLOW_TARGET,
                    "verification page reached a normal file page; keeping verifier open for manual close"
                );
            }
        }
    })
    .build()
    .map_err(|e| {
        error!(target: FLOW_TARGET, error = %e, "verification window build failed");
        ScrapingError::WindowError(e.to_string())
    })?;

    info!(
        target: FLOW_TARGET,
        label = ?win.label(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "verification window created"
    );

    if let Err(error) = win.show() {
        error!(target: FLOW_TARGET, error = %error, "verification window could not be shown");
        return Err(ScrapingError::WindowError(error.to_string()));
    }

    // The policy was already applied to the shared context before window
    // creation; applying it here also covers platforms with per-view state.
    enable_verification_cookies(&win)?;

    match win.set_focus() {
        Ok(()) => info!(target: FLOW_TARGET, "verification window focused"),
        Err(error) => {
            warn!(target: FLOW_TARGET, error = %error, "verification window focus failed")
        }
    }

    let (closed_tx, closed_rx) = oneshot::channel();
    let closed_tx = Arc::new(Mutex::new(Some(closed_tx)));

    let closed_tx_for_event = Arc::clone(&closed_tx);
    win.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            info!(target: FLOW_TARGET, "verification window destroyed");
            if let Ok(mut sender) = closed_tx_for_event.lock()
                && let Some(sender) = sender.take()
            {
                let _ = sender.send(());
            }
        }
    });

    // Never block the GTK/WebKit event-loop thread while waiting for the user.
    // The caller remains an async task and the UI can continue painting/input.
    info!(target: FLOW_TARGET, "waiting for verification window to close");
    if timeout(Duration::from_secs(180), closed_rx).await.is_err() {
        warn!(target: FLOW_TARGET, "verification window timed out; closing it");
        let _ = win.close();
        return Err(ScrapingError::TimeoutError(
            "Browser verification timed out after 180 seconds".to_string(),
        ));
    }

    let page_finished = target_page_finished.load(std::sync::atomic::Ordering::Acquire);
    info!(
        target: FLOW_TARGET,
        page_finished,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "verification window closed; checking whether the hoster page loaded"
    );
    if !page_finished {
        return Err(ScrapingError::WindowError(
            "The browser verification window closed before the hoster page finished loading. No verification cookie was accepted.".to_string(),
        ));
    }

    // FuckingFast direct links are captured natively from attempted /dl/
    // navigations. They never pass through document.title, so long signed URLs
    // cannot be truncated by WebKit. Once every expected part is present, no
    // particular Cloudflare cookie name is required for this attempt.
    if !browser_extraction_links.is_empty() {
        let extracted_direct_urls = browser_results
            .lock()
            .map_err(|_| {
                ScrapingError::WindowError(
                    "Browser extraction result lock was poisoned".to_string(),
                )
            })?
            .take()
            .transpose()
            .map_err(ScrapingError::WindowError)?
            .unwrap_or_default();
        if extracted_direct_urls.len() != browser_extraction_links.len() {
            return Err(ScrapingError::WindowError(format!(
                "Browser extracted {} of {} FuckingFast links",
                extracted_direct_urls.len(),
                browser_extraction_links.len()
            )));
        }
        info!(
            target: FLOW_TARGET,
            attempt_id,
            extracted_link_count = extracted_direct_urls.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "browser-context direct-link extraction succeeded"
        );
        return Ok(extracted_direct_urls);
    }

    // Read the shared webview cookie store from a temporary HTTP webview. This
    // avoids touching the destroyed solver window while still preserving the
    // cookies that the user just earned in the challenge.
    info!(target: FLOW_TARGET, "verification window closed; creating hidden cookie exporter");
    let win = tauri::WebviewWindowBuilder::new(
        app,
        "hoster_cookies_exporter",
        tauri::WebviewUrl::External(target_url.clone()),
    )
    .title("Reading browser verification")
    .visible(false)
    .build()
    .map_err(|e| {
        error!(target: FLOW_TARGET, error = %e, "cookie exporter window build failed");
        ScrapingError::WindowError(e.to_string())
    })?;

    let all_cookies = win.cookies_for_url(target_url).map_err(|e| {
        error!(target: FLOW_TARGET, error = %e, "cookie exporter could not read cookies");
        ScrapingError::CookieError(e.to_string())
    })?;
    let exported_cookie_count = all_cookies.len();
    let exported_cookie_names = all_cookies
        .iter()
        .map(|cookie| cookie.name())
        .collect::<Vec<_>>()
        .join(",");
    let has_cf_clearance = all_cookies
        .iter()
        .any(|cookie| cookie.name() == "cf_clearance");

    info!(
        target: FLOW_TARGET,
        cookie_count = exported_cookie_count,
        cookie_names = %exported_cookie_names,
        has_cf_clearance,
        "cookie exporter read browser cookies"
    );

    _ = win.close();

    let captured_cookies: Vec<Cookie> = all_cookies
        .into_iter()
        .filter(|cookie| {
            if !cookie_names.is_empty() && !cookie_names.iter().any(|name| cookie.name() == *name) {
                return false;
            }

            cookie.domain().is_none_or(|domain| {
                let clean_domain = domain.trim_start_matches('.');
                target_host == clean_domain || target_host.ends_with(&format!(".{clean_domain}"))
            })
        })
        .map(|c| Cookie {
            name: c.name().to_string(),
            value: c.value().to_string(),
            domain: c.domain().map(|d| d.to_string()),
            path: c.path().map(|p| p.to_string()),
            expires: c.expires().and_then(|expiration| {
                expiration
                    .datetime()
                    .and_then(|datetime| datetime.format(&Rfc2822).ok())
            }),
            max_age: c.max_age().map(|d| d.whole_seconds()),
        })
        .collect();

    if captured_cookies.is_empty() {
        warn!(
            target: FLOW_TARGET,
            host = %target_host,
            available_cookie_count = exported_cookie_count,
            requested_cookie_names = cookie_names.len(),
            "cookie export produced no usable verification cookies"
        );
        return Err(ScrapingError::CookieError(format!(
            "No verification cookies were found for {target_host}"
        )));
    }

    if let Some(required_cookie_name) = required_cookie_name
        && !captured_cookies
            .iter()
            .any(|cookie| cookie.name == required_cookie_name)
    {
        warn!(
            target: FLOW_TARGET,
            host = %target_host,
            required_cookie_name,
            captured_cookie_count = captured_cookies.len(),
            "verification window closed without the required clearance cookie"
        );
        return Err(ScrapingError::CookieError(format!(
            "Verification window closed without a {required_cookie_name} cookie"
        )));
    }

    info!(
        target: FLOW_TARGET,
        host = %target_host,
        count = captured_cookies.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "updating browser challenge cookies"
    );
    update_client_cookies(captured_cookies).await?;

    info!(
        target: FLOW_TARGET,
        host = %target_host,
        extracted_link_count = 0,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "browser challenge flow completed"
    );

    Ok(Vec::new())
}

pub async fn handle_ddos_guard_captcha(
    app: &tauri::AppHandle,
    url: &str,
) -> Result<(), ScrapingError> {
    info!(target: FLOW_TARGET, "starting DDOS-Guard browser verification helper");
    handle_browser_challenge(
        app,
        url,
        "Solve website verification",
        &["__ddg1_", "__ddg2_"],
        true,
        None,
        &[],
    )
    .await
    .map(|_| ())
}

/// Opens a visible browser window so a user can complete a Cloudflare check
/// for a file hoster. The function returns only after the window is closed and
/// the resulting cookies have been persisted for reqwest/aria2 extraction.
pub async fn handle_fuckingfast_challenge(
    app: &tauri::AppHandle,
    links: &[String],
) -> Result<Vec<String>, ScrapingError> {
    let url = links.first().ok_or_else(|| {
        ScrapingError::WindowError("No FuckingFast links were provided".to_string())
    })?;
    info!(target: FLOW_TARGET, "starting FuckingFast browser verification helper");
    handle_browser_challenge(
        app,
        url,
        "Preparing FuckingFast downloads",
        // Capture all cookies scoped to the hoster. Cloudflare has changed
        // challenge cookie names over time, so filtering to a hard-coded list
        // would make successful verification look like a failure.
        &[],
        true,
        Some("cf_clearance"),
        links,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::browser_direct_download_url;
    use tauri::Url;

    #[test]
    fn recognizes_only_fuckingfast_direct_download_navigations() {
        let direct = Url::parse("https://fuckingfast.co/dl/signed-token?key=value").unwrap();
        let direct_subdomain =
            Url::parse("https://dl.fuckingfast.co/dl/another-token#fragment").unwrap();
        let file_page = Url::parse("https://fuckingfast.co/ABC123").unwrap();
        let lookalike = Url::parse("https://evil.example/dl/signed-token").unwrap();

        assert_eq!(
            browser_direct_download_url(&direct),
            Some(direct.to_string())
        );
        assert_eq!(
            browser_direct_download_url(&direct_subdomain),
            Some(direct_subdomain.to_string())
        );
        assert_eq!(browser_direct_download_url(&file_page), None);
        assert_eq!(browser_direct_download_url(&lookalike), None);
    }
}
