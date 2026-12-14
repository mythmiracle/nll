use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

#[cfg(target_os = "android")]
use tauri::plugin::PluginHandle;

#[cfg(target_os = "android")]
const PLUGIN_IDENTIFIER: &str = "io.nll.launcher.plugin";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportGameResult {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub staging_dir: String,
    #[serde(default)]
    pub html_candidates: Vec<String>,
    #[serde(default)]
    pub suggested_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickTextResult {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveTextResult {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickBinaryResult {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub base64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchTextResult {
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFileResult {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallApkResult {
    #[serde(default)]
    pub started: bool,
    #[serde(default)]
    pub needs_permission: bool,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StagingArgs<'a> {
    staging_root: &'a str,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickTextArgs {
    max_bytes: u64,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveTextArgs<'a> {
    file_name: &'a str,
    mime_type: &'a str,
    source_path: &'a str,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickBinaryArgs {
    max_bytes: u64,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidUiArgs {
    bar_style: String,
    enabled: bool,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FetchTextArgs<'a> {
    url: &'a str,
    max_bytes: u64,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadFileArgs<'a> {
    url: &'a str,
    dest_path: &'a str,
    max_bytes: u64,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallApkArgs<'a> {
    apk_path: &'a str,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishAppArgs {
    move_to_back: bool,
}

pub struct NllAndroid<R: Runtime> {
    #[cfg(target_os = "android")]
    handle: PluginHandle<R>,
    #[cfg(not(target_os = "android"))]
    _marker: std::marker::PhantomData<fn() -> R>,
}

impl<R: Runtime> NllAndroid<R> {
    pub fn pick_and_import_game(&self, staging_root: &str) -> Result<ImportGameResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<ImportGameResult>(
                    "pickAndImportGame",
                    StagingArgs { staging_root },
                )
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = staging_root;
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn pick_text_file(&self, max_bytes: u64) -> Result<PickTextResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<PickTextResult>("pickTextFile", PickTextArgs { max_bytes })
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = max_bytes;
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn save_text_file(
        &self,
        file_name: &str,
        mime_type: &str,
        source_path: &str,
    ) -> Result<SaveTextResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<SaveTextResult>(
                    "saveTextFile",
                    SaveTextArgs {
                        file_name,
                        mime_type,
                        source_path,
                    },
                )
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (file_name, mime_type, source_path);
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn pick_binary_file(&self, max_bytes: u64) -> Result<PickBinaryResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<PickBinaryResult>(
                    "pickBinaryFile",
                    PickBinaryArgs { max_bytes },
                )
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = max_bytes;
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn set_android_ui(&self, enabled: bool, bar_style: String) -> Result<(), String> {
        #[cfg(target_os = "android")]
        {
            let _: serde_json::Value = self
                .handle
                .run_mobile_plugin("setAndroidUi", AndroidUiArgs { enabled, bar_style })
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (enabled, bar_style);
            Ok(())
        }
    }

    pub fn fetch_text(&self, url: &str, max_bytes: u64) -> Result<String, String> {
        #[cfg(target_os = "android")]
        {
            let res: FetchTextResult = self
                .handle
                .run_mobile_plugin("fetchText", FetchTextArgs { url, max_bytes })
                .map_err(|e| e.to_string())?;
            Ok(res.text)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (url, max_bytes);
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn download_file(
        &self,
        url: &str,
        dest_path: &str,
        max_bytes: u64,
    ) -> Result<DownloadFileResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<DownloadFileResult>(
                    "downloadFile",
                    DownloadFileArgs {
                        url,
                        dest_path,
                        max_bytes,
                    },
                )
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (url, dest_path, max_bytes);
            Err("Android 전용 기능입니다.".into())
        }
    }

    #[cfg(target_os = "android")]
    pub fn ensure_install_permission(&self) -> Result<bool, String> {
        #[derive(Deserialize)]
        struct Permission {
            granted: bool,
        }
        self.handle
            .run_mobile_plugin::<Permission>("ensureInstallPermission", serde_json::json!({}))
            .map(|permission| permission.granted)
            .map_err(|e| e.to_string())
    }

    pub fn install_apk(&self, apk_path: &str) -> Result<InstallApkResult, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<InstallApkResult>("installApk", InstallApkArgs { apk_path })
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = apk_path;
            Err("Android 전용 기능입니다.".into())
        }
    }

    pub fn finish_app(&self, move_to_back: bool) -> Result<(), String> {
        #[cfg(target_os = "android")]
        {
            let _: serde_json::Value = self
                .handle
                .run_mobile_plugin("finishApp", FinishAppArgs { move_to_back })
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = move_to_back;
            Ok(())
        }
    }
}

pub trait NllAndroidExt<R: Runtime> {
    fn nll_android(&self) -> tauri::State<'_, NllAndroid<R>>;
}

impl<R: Runtime, T: Manager<R>> NllAndroidExt<R> for T {
    fn nll_android(&self) -> tauri::State<'_, NllAndroid<R>> {
        self.state::<NllAndroid<R>>()
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("nll-android")
        .setup(|app: &AppHandle<R>, api| {
            #[cfg(target_os = "android")]
            {
                let handle = api.register_android_plugin(PLUGIN_IDENTIFIER, "NllAndroidPlugin")?;
                app.manage(NllAndroid { handle });
            }
            #[cfg(not(target_os = "android"))]
            {
                let _ = api;
                app.manage(NllAndroid::<R> {
                    _marker: std::marker::PhantomData,
                });
            }
            Ok(())
        })
        .build()
}
