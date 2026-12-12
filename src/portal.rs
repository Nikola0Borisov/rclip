//! Screen capture permission via xdg-desktop-portal (works on Hyprland, KDE,
//! GNOME, ...). The portal hands back a PipeWire fd + node id that
//! GStreamer's `pipewiresrc` can read from.

use anyhow::{Context, Result, anyhow};
use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use std::os::fd::OwnedFd;
use std::sync::mpsc;

pub struct Capture {
    pub fd: OwnedFd,
    pub node_id: u32,
    pub size: Option<(i32, i32)>,
}

/// Opens a screencast session. The portal session lives on a background
/// thread for the life of the process (closing it would stop the stream).
pub fn open(restore_token: Option<String>, show_cursor: bool) -> Result<Capture> {
    let (tx, rx) = mpsc::channel::<Result<(Capture, Option<String>)>>();

    std::thread::Builder::new()
        .name("portal".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(e.into()));
                    return;
                }
            };
            rt.block_on(async move {
                let result = async {
                    let proxy = Screencast::new()
                        .await
                        .context("xdg-desktop-portal ScreenCast is not available. Is xdg-desktop-portal-hyprland (or -kde/-gnome) installed and running?")?;
                    let session = proxy.create_session(Default::default()).await?;

                    let available = proxy.available_cursor_modes().await.unwrap_or(CursorMode::HIDDEN);
                    let cursor = if show_cursor && available.contains(CursorMode::EMBEDDED) {
                        CursorMode::EMBEDDED
                    } else {
                        CursorMode::HIDDEN
                    };

                    proxy
                        .select_sources(
                            &session,
                            SelectSourcesOptions::default()
                                .set_cursor_mode(cursor)
                                .set_sources(SourceType::MONITOR | SourceType::WINDOW)
                                .set_multiple(false)
                                .set_restore_token(restore_token.as_deref())
                                .set_persist_mode(PersistMode::ExplicitlyRevoked),
                        )
                        .await
                        .context("portal SelectSources failed")?;

                    let streams = proxy
                        .start(&session, None, Default::default())
                        .await?
                        .response()
                        .context("screen share was cancelled or denied")?;
                    let stream = streams
                        .streams()
                        .first()
                        .cloned()
                        .ok_or_else(|| anyhow!("portal returned no streams"))?;
                    let token = streams.restore_token().map(str::to_string);

                    let fd = proxy
                        .open_pipe_wire_remote(&session, Default::default())
                        .await?;

                    anyhow::Ok((
                        Capture {
                            fd,
                            node_id: stream.pipe_wire_node_id(),
                            size: stream.size(),
                        },
                        token,
                        proxy,
                        session,
                    ))
                }
                .await;

                match result {
                    Ok((cap, token, proxy, session)) => {
                        let _ = tx.send(Ok((cap, token)));
                        // Keep the portal session alive forever.
                        let _keep = (proxy, session);
                        std::future::pending::<()>().await;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            });
        })?;

    let (cap, token) = rx
        .recv()
        .map_err(|_| anyhow!("portal thread exited unexpectedly"))??;
    if let Some(t) = token {
        crate::config::save_restore_token(&t);
    }
    Ok(cap)
}
