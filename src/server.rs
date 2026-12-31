use anyhow::{Context, Result, ensure};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use std::{convert::Infallible, process::Command, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Semaphore, task::spawn_blocking, time::timeout};

use crate::{
    app::{self, Action, App},
    files::Access,
    model,
    store::Store,
};

type Reply = Response<Full<Bytes>>;

struct Server {
    app: App,
    auth: String,
    host: String,
}

fn response(code: StatusCode, mime: &str, content: impl Into<Bytes>) -> Reply {
    Response::builder().status(code).header(header::CONTENT_TYPE,mime)
        .header(header::CACHE_CONTROL,"no-store")
        .header("X-Content-Type-Options","nosniff")
        .header("Referrer-Policy","no-referrer")
        .header("Content-Security-Policy","default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'")
        .body(Full::new(content.into())).unwrap()
}

fn json_response(data: Value) -> Reply {
    response(StatusCode::OK, "application/json", data.to_string())
}
fn failure(code: StatusCode, msg: &str) -> Reply {
    response(
        code,
        "application/json",
        json!({"success":false,"message":msg}).to_string(),
    )
}

fn api(app: &App, method: Method, path: &str, id: &str, body: Bytes) -> Result<Reply> {
    if method == Method::POST && path == "/api/action" {
        let action = serde_json::from_slice(&body).context("请求格式有误")?;
        return Ok(json_response(app.run(action, false)?));
    }
    ensure!(method == Method::GET, "不支持该请求方式");
    // Sampling must not load profiles, wait for a configuration lock or trigger authorization.
    if path == "/api/memory" {
        return Ok(json_response(json!({
            "success": true,
            "pid": std::process::id(),
            "rss_bytes": crate::memory::rss_bytes(),
        })));
    }
    // Legacy scripts can keep their GET paths and response shapes, with an
    // Authorization header. https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/http_api.rs
    if path == "/api/toggle" {
        let msg = if id.is_empty() {
            "bad id."
        } else {
            match app.run(Action::Toggle { id: id.into() }, false) {
                Ok(_) => "ok",
                Err(e) if e.to_string().starts_with("找不到方案") => "not found.",
                Err(e) => {
                    eprintln!("切换失败 {e:#}");
                    "apply failed."
                }
            }
        };
        return Ok(response(StatusCode::OK, "text/plain; charset=utf-8", msg));
    }
    if path == "/api/refresh" {
        return Ok(json_response(
            app.run(Action::Refresh { id: id.into() }, false)?,
        ));
    }
    let db = if path == "/api/list" {
        Store::catalog(&app.config)?
    } else {
        Store::open(&app.config)?
    };
    let data = match path {
        "/api/list" => {
            json!({"success":true,"data":app::listing(&db),"hosts":app.hosts,"mode":app.mode(&db),"sudo":app.access!=Access::Direct,"dialog":app.access!=Access::Direct && cfg!(target_os="macos")})
        }
        "/api/show" => {
            let n = model::resolve(&db.tree, id)?;
            let content = if n.kind() == "folder" {
                String::new()
            } else {
                db.aggregate(Some(&n.id))?
            };
            json!({"success":true,"content":content})
        }
        "/api/preview" => {
            let (old, new) = app.preview(&db)?;
            json!({"success":true,"content":new,"changed":old!=new})
        }
        "/api/export" => {
            let mut res = json_response(db.export()?);
            res.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_static("attachment; filename=swh_data.json"),
            );
            return Ok(res);
        }
        _ => return Ok(failure(StatusCode::NOT_FOUND, "接口不存在")),
    };
    Ok(json_response(data))
}

async fn route(server: Arc<Server>, req: Request<Incoming>) -> Reply {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        != Some(server.host.as_str())
    {
        return failure(StatusCode::FORBIDDEN, "请使用启动时的本机地址");
    }
    let path = req.uri().path().to_owned();
    if req.method() == Method::GET {
        let asset = match path.as_str() {
            "/" => Some((
                "text/html; charset=utf-8",
                include_str!("../web/index.html"),
            )),
            "/app.js" => Some((
                "text/javascript; charset=utf-8",
                include_str!("../web/app.js"),
            )),
            "/style.css" => Some(("text/css; charset=utf-8", include_str!("../web/style.css"))),
            _ => None,
        };
        if let Some((mime, text)) = asset {
            return response(StatusCode::OK, mime, text);
        }
    }
    if req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        != Some(&server.auth)
    {
        return failure(StatusCode::UNAUTHORIZED, "请重新打开终端中的完整链接");
    }
    let id = form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let method = req.method().clone();
    let Ok(Ok(body)) = timeout(
        Duration::from_secs(15),
        Limited::new(req.into_body(), 4 * 1024 * 1024).collect(),
    )
    .await
    else {
        return failure(StatusCode::PAYLOAD_TOO_LARGE, "请求超时或超过 4 MiB");
    };
    match spawn_blocking(move || api(&server.app, method, &path, &id, body.to_bytes())).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(e)) => failure(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "服务内部错误"),
    }
}

pub async fn serve(app: App, port: u16, auto_refresh: bool, open: bool) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .context("无法监听本地端口，请检查 SwitchHosts 是否已退出，或指定 --port")?;
    let host = listener.local_addr()?.to_string();
    let token = match std::env::var("MYHOST_TOKEN") {
        Ok(token) => {
            ensure!(
                token.len() >= 24
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "MYHOST_TOKEN 至少 24 位，只支持英文字母、数字和 -_."
            );
            token
        }
        Err(_) => crate::random_id()?,
    };
    let url = format!("http://{host}/#{token}");
    println!("{url}");
    if app.access == Access::Terminal {
        eprintln!("写入系统 hosts 时请在本终端完成 sudo 授权");
    } else if app.access != Access::Direct {
        eprintln!("写入系统 hosts 时，请在 macOS 系统弹窗中授权");
    }
    if open {
        let opener = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        if let Err(e) = Command::new(opener).arg(&url).status() {
            eprintln!("请手动打开链接 {e}");
        }
    }
    let server = Arc::new(Server {
        app,
        host,
        auth: format!("Bearer {token}"),
    });
    if auto_refresh {
        let server = server.clone();
        tokio::spawn(async move {
            loop {
                let state = server.clone();
                if let Ok(Err(e)) = spawn_blocking(move || state.app.refresh_due()).await {
                    eprintln!("检查订阅失败 {e:#}");
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        });
    }
    let slots = Arc::new(Semaphore::new(16));
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async {
        #[cfg(unix)]
        tokio::select! { _=terminate.recv()=>{}, _=tokio::signal::ctrl_c()=>{} }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(stop);
    loop {
        let (stream, _) = tokio::select! {
            result=listener.accept()=>result?,
            _=&mut stop=>return Ok(()),
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let state = server.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(route(state, req).await) }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}
