use crate::Result;
#[cfg(all(windows, not(test)))]
use crate::error;

#[cfg(all(windows, not(test)))]
pub(crate) async fn capture_webview_png(window: &tauri::WebviewWindow) -> Result<Vec<u8>> {
    use tokio::sync::oneshot;
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use windows::Win32::System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};

    let (tx, rx) = oneshot::channel::<Result<Vec<u8>>>();
    let tx_cell = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));

    window
        .with_webview(move |webview| {
            let send_err = |msg: String| {
                if let Some(tx) = tx_cell.lock().ok().and_then(|mut g| g.take()) {
                    let _ = tx.send(Err(msg));
                }
            };

            let controller = webview.controller();
            let core = match unsafe { controller.CoreWebView2() } {
                Ok(c) => c,
                Err(e) => {
                    send_err(format!("CoreWebView2 핸들 조회 실패: {e}"));
                    return;
                }
            };
            let stream: IStream = match unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) } {
                Ok(s) => s,
                Err(e) => {
                    send_err(format!("메모리 스트림 생성 실패: {e}"));
                    return;
                }
            };
            let stream_for_cb = stream.clone();
            let tx_for_cb = tx_cell.clone();
            let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
                let outcome = (|| -> Result<Vec<u8>> {
                    hr.map_err(error)?;
                    let mut stat = STATSTG::default();
                    unsafe { stream_for_cb.Stat(&mut stat, STATFLAG_NONAME) }.map_err(error)?;
                    let size = stat.cbSize as usize;
                    if size == 0 || size > 64 * 1024 * 1024 {
                        return Err(format!("비정상 스크린샷 크기: {size}B"));
                    }
                    unsafe { stream_for_cb.Seek(0, STREAM_SEEK_SET, None) }.map_err(error)?;
                    let mut buf = vec![0u8; size];
                    let mut read_total = 0usize;
                    while read_total < size {
                        let mut chunk_read = 0u32;
                        let chunk_len = (size - read_total).min(u32::MAX as usize) as u32;
                        let hr_read = unsafe {
                            stream_for_cb.Read(
                                buf[read_total..].as_mut_ptr() as *mut core::ffi::c_void,
                                chunk_len,
                                Some(&mut chunk_read),
                            )
                        };
                        hr_read.ok().map_err(error)?;
                        if chunk_read == 0 {
                            break;
                        }
                        read_total += chunk_read as usize;
                    }
                    buf.truncate(read_total);
                    Ok(buf)
                })();
                if let Some(tx) = tx_for_cb.lock().ok().and_then(|mut g| g.take()) {
                    let _ = tx.send(outcome);
                }
                Ok(())
            }));

            if let Err(e) = unsafe {
                core.CapturePreview(
                    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                    &stream,
                    &handler,
                )
            } {
                send_err(format!("CapturePreview 호출 실패: {e}"));
            }
        })
        .map_err(error)?;

    match tokio::time::timeout(std::time::Duration::from_secs(10), rx).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => Err("스크린샷 캡처 채널이 예기치 않게 종료되었습니다.".into()),
        Err(_) => Err("WebView2 스크린샷 캡처 시간이 초과되었습니다.".into()),
    }
}

#[cfg(not(all(windows, not(test))))]
#[allow(dead_code)]
pub(crate) async fn capture_webview_png(_window: &tauri::WebviewWindow) -> Result<Vec<u8>> {
    Err("WebView2 네이티브 스크린샷은 현재 Windows에서만 지원됩니다.".into())
}
