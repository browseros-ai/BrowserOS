//! Independent observations for Pursue. Use the admitted view, its profile
//! and isolated DOM reads even when page-world evaluation is enabled elsewhere.
use browseros_core::{BrowserView, PageId, PageJs, Ref, pages::NewPageOptions};
use browseros_decide::drive::ControlFacts;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;

pub(super) async fn describe(
    view: &BrowserView,
    page: PageId,
    reference: &str,
    enter: bool,
    require_focus: bool,
) -> Option<ControlFacts> {
    let observer = view.observe(page).await.ok()?;
    let el = observer.resolve_ref(&Ref(reference.into())).await.ok()?;
    let mut js = PageJs::isolated_only(&el.session);
    if let Some(frame) = &el.entry.frame_id {
        js = js.in_frame(frame);
    }
    let mut facts: ControlFacts = js
        .call(
            el.backend_node_id,
            include_str!("control.js"),
            &[
                json!(el.entry.role),
                json!(el.entry.name),
                json!(enter),
                json!(require_focus),
            ],
        )
        .await
        .ok()?;
    facts.backend_node_id = el.backend_node_id;
    Some(facts)
}

#[derive(serde::Deserialize)]
struct Reading {
    url: String,
    login: bool,
    lines: Vec<String>,
}
const READ: &str = r#"(() => ({
  url: location.href,
  login: /(?:^|\/)(?:sign[-_]?in|log[-_]?in|auth)(?:\/|$)/i.test(location.pathname)
    || /^(sign in|log in|login)\b/i.test(document.title.trim())
    || !!document.querySelector('input[type=password]')
    || /^(sign in|log in|login)\b/i.test(document.querySelector('h1')?.innerText?.trim() || ''),
  lines: document.body.innerText.split(/\r?\n/)
}))()"#;

async fn load(view: &BrowserView, page: PageId, address: &Url) -> Option<Vec<String>> {
    let nav = view.nav(page.clone()).await.ok()?;
    let result = nav.goto(address.as_str()).await.ok()?;
    if result.download || result.status.is_some_and(|status| status >= 400) {
        return None;
    }
    let session = view.page_session(page).await.ok()?;
    let reading: Reading = PageJs::isolated_only(&session.session)
        .eval(READ)
        .await
        .ok()?;
    let landed = Url::parse(&reading.url).ok()?;
    (!reading.login && same_address(address, &landed)).then_some(reading.lines)
}

fn same_address(asked: &Url, landed: &Url) -> bool {
    fn path(path: &str) -> &str {
        if path.len() > 1 {
            path.strip_suffix('/').unwrap_or(path)
        } else {
            path
        }
    }
    let mut asked_query = asked.query_pairs().into_owned().collect::<Vec<_>>();
    let mut landed_query = landed.query_pairs().into_owned().collect::<Vec<_>>();
    // A route may use the first occurrence of a repeated key. Stable sorting
    // by key allows reordering distinct parameters without changing that choice.
    asked_query.sort_by(|a, b| a.0.cmp(&b.0));
    landed_query.sort_by(|a, b| a.0.cmp(&b.0));
    asked.origin() == landed.origin()
        && path(asked.path()) == path(landed.path())
        && asked_query == landed_query
        && asked.fragment() == landed.fragment()
}

pub(super) async fn read(
    view: &BrowserView,
    working: PageId,
    address: &str,
    cancel: &CancellationToken,
) -> Result<Vec<String>, String> {
    let address = Url::parse(address).map_err(|_| "invalid evidence address")?;
    let working = view
        .page(working)
        .await
        .map_err(|_| "working page unavailable")?;
    let options = NewPageOptions {
        background: Some(true),
        window_id: working.window_id,
        ..Default::default()
    };
    let view = view.clone();
    let cancel = cancel.clone();
    let (mut send, receive) = tokio::sync::oneshot::channel();
    // A caller can drop the future while createTab is in flight, before we
    // know the id. Keep ownership in a task through creation and cleanup.
    tokio::spawn(async move {
        let Ok(page) = view.new_page("about:blank", options).await else {
            return;
        };
        let result = tokio::select! {
            biased;
            _ = send.closed() => None,
            _ = cancel.cancelled() => None,
            value = async {
                let pinned = view.with_expected_created_page(&page).ok()?;
                load(&pinned, page.page_id.clone(), &address).await
            } => value,
        };
        // The tab integer can be reused while a read is pending. Close
        // only the target returned by creation, including on an unbound view.
        let target = page.target_id.as_str();
        if !target.is_empty()
            && view
                .cdp("Browser.closeTab", json!({"targetId":target}), None)
                .await
                .is_ok()
        {
            let _ = view.list_pages().await;
            let _ = send.send(result);
        }
    });
    receive
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "could not read the evidence page".into())
}

#[cfg(test)]
mod tests;
