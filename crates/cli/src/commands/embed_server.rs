//! `monoharness embed-server`: one memory model for several installations on a computer.

use std::io::Write;

use crate::EmbedServerArgs;

pub(crate) fn cmd_embed_server(args: EmbedServerArgs, out: &mut dyn Write) -> Result<u8, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to start tokio runtime: {e}"))?;
    let ready = |address| {
        let _ = writeln!(out, "EmbeddingGemma 2 answers on {address}");
        let _ = out.flush();
    };
    rt.block_on(monoharness_web::embed_server::serve(
        args.folder,
        args.port,
        ready,
    ))?;
    Ok(0)
}
