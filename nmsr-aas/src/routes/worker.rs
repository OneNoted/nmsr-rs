use std::{
    io::{self, Read, Write},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use nmsr_rendering::high_level::pipeline::{
    Backends, Features, GraphicsContext, GraphicsContextDescriptor, GraphicsContextPools,
};
#[cfg(feature = "renderdoc")]
use renderdoc::{RenderDoc, V141};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::Mutex,
};

use crate::{
    config::NmsrConfiguration,
    error::{NMSRaaSError, Result},
    model::{
        armor::manager::VanillaMinecraftArmorManager, request::RenderRequest,
        resolver::ResolvedRenderRequest,
    },
};

pub const ARG: &str = "--render-worker";
const IDLE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Worker {
    child: Mutex<Option<(Child, Instant)>>,
}

impl Worker {
    pub fn new() -> Arc<Self> {
        let worker = Arc::new(Self::default());
        let weak = Arc::downgrade(&worker);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE).await;
                let Some(worker) = weak.upgrade() else { return };
                let mut slot = worker.child.lock().await;
                if slot
                    .as_ref()
                    .is_some_and(|(_, last)| last.elapsed() >= IDLE)
                {
                    if let Some((mut child, _)) = slot.take() {
                        drop(child.stdin.take());
                        let _ = child.wait().await;
                    }
                }
            }
        });
        worker
    }

    pub async fn render(
        &self,
        request: &RenderRequest,
        resolved: &ResolvedRenderRequest,
    ) -> Result<Vec<u8>> {
        self.exchange(request, resolved)
            .await
            .map_err(|e| NMSRaaSError::ClonedError(format!("Render worker: {e}")))?
            .map_err(NMSRaaSError::ClonedError)
    }

    async fn exchange(
        &self,
        request: &RenderRequest,
        resolved: &ResolvedRenderRequest,
    ) -> io::Result<std::result::Result<Vec<u8>, String>> {
        let mut slot = self.child.lock().await;
        let message = postcard::to_allocvec(&(request, resolved)).map_err(io::Error::other)?;
        if let Some((child, _)) = slot.as_mut() {
            if child.try_wait()?.is_some() {
                slot.take();
            }
        }
        let mut child = match slot.take() {
            Some((child, _)) => child,
            _ => Command::new(std::env::current_exe()?)
                .arg(ARG)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?,
        };
        let input = child.stdin.as_mut().unwrap();
        input.write_u64(message.len() as u64).await?;
        input.write_all(&message).await?;
        let output = child.stdout.as_mut().unwrap();
        let size = output.read_u64().await?;
        let mut data = vec![0; size as usize];
        output.read_exact(&mut data).await?;
        let reply = postcard::from_bytes(&data).map_err(io::Error::other)?;
        *slot = Some((child, Instant::now()));
        Ok(reply)
    }
}

pub async fn serve(config: &NmsrConfiguration) -> anyhow::Result<()> {
    let renderer = Renderer::new(config).await?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; 8];
    while let Ok(()) = input.read_exact(&mut header) {
        let mut data = vec![0; u64::from_be_bytes(header) as usize];
        input.read_exact(&mut data)?;
        let (mut request, resolved): (RenderRequest, ResolvedRenderRequest) =
            postcard::from_bytes(&data)?;
        let result = super::render_model::internal_render_model(&mut request, &renderer, &resolved)
            .await
            .map_err(|e| e.to_string());
        let reply = postcard::to_allocvec(&result)?;
        output.write_all(&(reply.len() as u64).to_be_bytes())?;
        output.write_all(&reply)?;
        output.flush()?;
    }
    Ok(())
}

pub(super) struct Renderer {
    pub context: Arc<GraphicsContext<'static>>,
    pub pools: GraphicsContextPools<'static>,
    pub armor_manager: Option<Arc<VanillaMinecraftArmorManager>>,
    #[cfg(feature = "renderdoc")]
    pub render_doc: Mutex<RenderDoc<V141>>,
}

impl Renderer {
    async fn new(config: &NmsrConfiguration) -> Result<Self> {
        let rendering_config = config.rendering;
        #[cfg(feature = "renderdoc")]
        let mut rd: RenderDoc<V141> = RenderDoc::new()?;

        #[cfg(feature = "renderdoc")]
        {
            rd.set_capture_file_path_template("captures/nmsr");
        }

        let graphics_context = GraphicsContext::new(GraphicsContextDescriptor {
            backends: Some(Backends::all()),
            surface_provider: Box::new(|_| None),
            default_size: (0, 0),
            texture_format: None,
            features: Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
            limits: None,
            blend_state: None,
            sample_count: rendering_config.as_ref().map(|c| c.sample_count),
            use_smaa: rendering_config.as_ref().map(|c| c.use_smaa),
        })
        .await?;

        let graphics_context = Arc::new(graphics_context);

        let pools = GraphicsContextPools::new(graphics_context.clone())?;

        Ok(Self {
            context: graphics_context,
            pools,
            armor_manager: super::armor_manager(config).await?,
            #[cfg(feature = "renderdoc")]
            render_doc: Mutex::new(rd),
        })
    }
}
