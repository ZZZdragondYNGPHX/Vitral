//! Local-only OCR. No network or shell interpolation is used by either backend.
use crate::{clip::normalize_ocr_text, error::VitralError};
use std::path::Path;

pub fn extract_text_from_png(blob_path: &Path) -> Result<String, VitralError> {
    let metadata = std::fs::symlink_metadata(blob_path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            VitralError::NotFound("local OCR image not found".into())
        } else {
            VitralError::Io(error.to_string())
        }
    })?;
    if !metadata.is_file()
        || blob_path
            .extension()
            .is_none_or(|extension| extension != "png")
        || metadata.len() > crate::clip_media::MAX_CLIPBOARD_IMAGE_BYTES as u64
    {
        return Err(VitralError::InvalidArgument(
            "OCR requires a regular PNG file within the image size limit".into(),
        ));
    }
    let dimensions = image::ImageReader::open(blob_path)
        .map_err(|error| VitralError::Io(error.to_string()))?
        .with_guessed_format()
        .map_err(|error| VitralError::InvalidArgument(error.to_string()))?;
    if dimensions.format() != Some(image::ImageFormat::Png) {
        return Err(VitralError::InvalidArgument("OCR image is not PNG".into()));
    }
    let (width, height) = dimensions
        .into_dimensions()
        .map_err(|error| VitralError::InvalidArgument(error.to_string()))?;
    if width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || u64::from(width) * u64::from(height) * 4 > 128 * 1024 * 1024
    {
        return Err(VitralError::InvalidArgument(
            "OCR image dimensions exceed limit".into(),
        ));
    }
    let path =
        std::path::absolute(blob_path).map_err(|error| VitralError::Io(error.to_string()))?;
    let text = extract_platform(&path)?;
    normalize_ocr_text(&text)
        .ok_or_else(|| VitralError::InvalidArgument("OCR returned no text".into()))
}

#[cfg(any(target_os = "linux", windows))]
mod process {
    use super::*;
    use std::{
        io::Read,
        process::{Command, ExitStatus, Stdio},
        time::{Duration, Instant},
    };

    pub(super) fn run(command: &mut Command) -> Result<(ExitStatus, String, String), VitralError> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    VitralError::ModelUnavailable(
                        "未检测到本机 OCR 引擎，请安装 tesseract（中文请同时安装 chi_sim 语言包）"
                            .into(),
                    )
                } else {
                    VitralError::Io(error.to_string())
                }
            })?;
        fn drain(mut reader: impl Read) -> std::io::Result<Vec<u8>> {
            let mut output = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let read = reader.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                let keep = read.min(crate::clip::MAX_OCR_BYTES.saturating_sub(output.len()));
                output.extend_from_slice(&buffer[..keep]);
            }
            Ok(output)
        }
        // Drain both pipes concurrently so a verbose engine cannot block before exit.
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let out = std::thread::spawn(move || drain(stdout));
        let err = std::thread::spawn(move || drain(stderr));
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(match result {
                        Err(error) => VitralError::Io(error.to_string()),
                        _ => VitralError::Io("本机 OCR 超时（15 秒）".into()),
                    });
                }
            }
        };
        let stdout = out
            .join()
            .map_err(|_| VitralError::Internal("OCR stdout reader panicked".into()))?;
        let stderr = err
            .join()
            .map_err(|_| VitralError::Internal("OCR stderr reader panicked".into()))?;
        let status = status?;
        let decode = |bytes: std::io::Result<Vec<u8>>| -> Result<String, VitralError> {
            let bytes = bytes.map_err(|error| VitralError::Io(error.to_string()))?;
            // A bounded read may stop halfway through the final UTF-8 character.
            match std::str::from_utf8(&bytes) {
                Ok(text) => Ok(text.to_owned()),
                Err(error) if error.error_len().is_none() => {
                    Ok(std::str::from_utf8(&bytes[..error.valid_up_to()])
                        .unwrap()
                        .to_owned())
                }
                Err(error) => Err(VitralError::InvalidUtf8(format!("OCR output: {error}"))),
            }
        };
        Ok((status, decode(stdout)?, decode(stderr)?))
    }

    pub(super) fn tesseract(path: &Path) -> Result<String, VitralError> {
        static LANGUAGE: std::sync::OnceLock<Result<String, VitralError>> =
            std::sync::OnceLock::new();
        let language = LANGUAGE
            .get_or_init(|| {
                let (status, stdout, stderr) = run(Command::new("tesseract").arg("--list-langs"))?;
                if !status.success() {
                    return Err(VitralError::ModelUnavailable(format!(
                        "无法读取本机 OCR 语言包：{stderr}"
                    )));
                }
                let langs: Vec<_> = stdout.lines().map(str::trim).collect();
                match (langs.contains(&"chi_sim"), langs.contains(&"eng")) {
                    (true, true) => Ok("chi_sim+eng".into()),
                    (true, false) => Ok("chi_sim".into()),
                    (false, true) => Ok("eng".into()),
                    _ => Err(VitralError::ModelUnavailable(
                        "本机 OCR 缺少 eng 或 chi_sim 语言包".into(),
                    )),
                }
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let (status, stdout, stderr) = run(Command::new("tesseract")
            .arg(path)
            .args(["stdout", "-l", language, "--psm", "6"]))?;
        if !status.success() {
            return Err(VitralError::Io(format!(
                "tesseract OCR failed ({status}): {stderr}"
            )));
        }
        Ok(stdout)
    }
}

#[cfg(target_os = "linux")]
fn extract_platform(path: &Path) -> Result<String, VitralError> {
    process::tesseract(path)
}

#[cfg(windows)]
fn extract_platform(path: &Path) -> Result<String, VitralError> {
    // The image path is data in an environment variable, never PowerShell source.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
try {
    Add-Type -AssemblyName System.Runtime.WindowsRuntime
    $null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
    $null = [Windows.Storage.FileAccessMode, Windows.Storage, ContentType=WindowsRuntime]
    $null = [Windows.Storage.Streams.IRandomAccessStream, Windows.Storage.Streams, ContentType=WindowsRuntime]
    $null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
    $null = [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
    $null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
    $null = [Windows.Media.Ocr.OcrResult, Windows.Foundation, ContentType=WindowsRuntime]
    $null = [Windows.Globalization.Language, Windows.Globalization, ContentType=WindowsRuntime]
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('zh-CN'))
    if ($null -eq $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages() }
    if ($null -eq $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('en-US')) }
    if ($null -eq $engine) { throw 'No local WinRT OCR language available' }
} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 42 }
function Await($operation, $type) {
    $method = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } | Select-Object -First 1
    $task = $method.MakeGenericMethod($type).Invoke($null, @($operation))
    return $task.GetAwaiter().GetResult()
}
try {
    $file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:VITRAL_OCR_IMAGE_PATH)) ([Windows.Storage.StorageFile])
    $stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
    try {
        $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
        $bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
        try {
            $result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
            [Console]::Write(($result.Lines | ForEach-Object { $_.Text }) -join "`n")
        } finally { $bitmap.Dispose() }
    } finally { $stream.Dispose() }
} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }
"#;
    let result = process::run(
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                SCRIPT,
            ])
            .env("VITRAL_OCR_IMAGE_PATH", path),
    );
    match result {
        Ok((status, text, _)) if status.success() => Ok(text),
        Ok((status, _, error)) if status.code() != Some(42) => Err(VitralError::Io(format!(
            "WinRT OCR failed ({status}): {error}"
        ))),
        Ok((_, _, winrt_error)) => process::tesseract(path).map_err(|error| match error {
            VitralError::ModelUnavailable(message) => {
                VitralError::ModelUnavailable(format!("WinRT OCR 不可用：{winrt_error}；{message}"))
            }
            other => other,
        }),
        Err(VitralError::ModelUnavailable(_)) => process::tesseract(path),
        Err(error) => Err(error),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn extract_platform(_: &Path) -> Result<String, VitralError> {
    Err(VitralError::ModelUnavailable(
        "此平台尚无本机 OCR 后端".into(),
    ))
}

#[cfg(test)]
pub(crate) fn english_test_png() -> Vec<u8> {
    // Render a high-contrast 5x7 bitmap font without a font engine or fixture file.
    let mut image = image::GrayImage::from_pixel(740, 130, image::Luma([255]));
    let glyphs = [
        [17, 17, 17, 31, 17, 17, 17], // H
        [31, 16, 16, 30, 16, 16, 31], // E
        [16, 16, 16, 16, 16, 16, 31], // L
        [16, 16, 16, 16, 16, 16, 31], // L
        [14, 17, 17, 17, 17, 17, 14], // O
        [0, 0, 0, 0, 0, 0, 0],
        [17, 17, 17, 31, 17, 17, 17], // H
        [31, 16, 16, 30, 16, 16, 31], // E
        [16, 16, 16, 16, 16, 16, 31], // L
        [16, 16, 16, 16, 16, 16, 31], // L
        [14, 17, 17, 17, 17, 17, 14], // O
    ];
    for (index, glyph) in glyphs.iter().enumerate() {
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..5 {
                if bits & (1 << (4 - column)) != 0 {
                    for dy in 0..10 {
                        for dx in 0..10 {
                            image.put_pixel(
                                40 + index as u32 * 60 + column * 10 + dx,
                                30 + row as u32 * 10 + dy,
                                image::Luma([0]),
                            );
                        }
                    }
                }
            }
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn clipboard_ocr_png_validation_and_real_local_engine() {
        let dir =
            Temp(std::env::temp_dir().join(format!("vitral-ocr-test-{}", std::process::id())));
        std::fs::create_dir(&dir.0).unwrap();
        assert!(matches!(
            extract_text_from_png(&dir.0.join("missing.png")),
            Err(VitralError::NotFound(_))
        ));
        assert!(matches!(
            extract_text_from_png(&dir.0),
            Err(VitralError::InvalidArgument(_))
        ));
        let path = dir.0.join("text.png");
        std::fs::write(&path, b"not PNG").unwrap();
        assert!(matches!(
            extract_text_from_png(&path),
            Err(VitralError::InvalidArgument(_))
        ));
        let other = dir.0.join("text.jpg");
        std::fs::write(&other, english_test_png()).unwrap();
        assert!(matches!(
            extract_text_from_png(&other),
            Err(VitralError::InvalidArgument(_))
        ));
        std::fs::write(&path, english_test_png()).unwrap();
        #[cfg(unix)]
        {
            let link = dir.0.join("link.png");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(matches!(
                extract_text_from_png(&link),
                Err(VitralError::InvalidArgument(_))
            ));
        }
        #[cfg(target_os = "linux")]
        {
            match std::process::Command::new("tesseract")
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
            {
                Ok(status) if status.success() => {
                    let text = extract_text_from_png(&path).unwrap();
                    assert_eq!(text.to_uppercase(), "HELLO HELLO", "actual OCR: {text}");
                }
                _ => assert!(matches!(
                    extract_text_from_png(&path),
                    Err(VitralError::ModelUnavailable(_))
                )),
            }
        }
    }
}
