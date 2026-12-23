<div dir="rtl">

# Hex API برای ویندوز

کلید **Ctrl + Win** را نگه دارید و حرف بزنید. متن هنگام صحبت زیر نشانگر میکروفون ظاهر می‌شود و با رها کردن کلید در پنجرهٔ فعال قرار می‌گیرد. برنامه سبک است چون پردازش صدا را به سرویس گفتار می‌سپارد. برای دیکته به اینترنت و کلید API نیاز دارید. برای دیکته با مدل محلی، [نسخهٔ کامل Hex](https://github.com/eb30u/hex) را ببینید.

## شروع روی ویندوز

۱. با زنجیره‌ابزار Rust روی ویندوز، این دستور را در ریشهٔ مخزن اجرا کنید.

</div>

```powershell
cargo build --release --locked -j 2
Copy-Item config.example.json target\release\config.json
```

<div dir="rtl">

۲. فایل `config.json` را کنار `hex-api.exe` باز کنید. اگر در Hex پروفایل گفتار دارید، برنامه می‌تواند آن را وارد کند. برای تنظیم دستی، در `cloud_stt.profiles` پروفایلی با فیلدهای `id`، `name`، `provider`، `endpoint`، `model` و `api_keys` وارد کنید. برای Gemini مقدار `provider` برابر `gemini` است. در تنظیمات پیش‌فرض، اتصال به پروکسی نیاز دارد.

۳. فایل `target\release\hex-api.exe` را اجرا کنید. یک ویرایشگر متن باز کنید و با **Ctrl + Win** یک جمله را دیکته کنید. برای اجرای خودکار، میان‌بُر همین فایل را در پوشهٔ `shell:startup` ویندوز بگذارید. برای توقف دستی، فرایند `hex-api.exe` را در Task Manager ببندید.

## هنگام دیکته

- Gemini Live متن را هنگام صحبت نمایش می‌دهد. در حالت `smart` تپق‌ها و اصلاح‌های وسط جمله را پاک‌سازی می‌کند. حالت `verbatim` برای ثبت کلمه‌به‌کلمه است.
- اگر ارتباط زنده برقرار نشود، برنامه می‌تواند از REST استفاده کند. تنظیمات نشانگر، صدای کلید و رفتار میان‌بر در [فایل نمونه](config.example.json) آمده است.
- پس از درج متن، محتوای قبلی کلیپ‌بورد بازیابی می‌شود.

## تنظیمات (`config.json`)
در اولین اجرا، اگر `cloud_stt.profiles` در `config.json` خالی باشد و `import_hex_settings: true` باشد، پروفایل‌ها و کلیدهای API شما به‌صورت خودکار از `%APPDATA%\hex\settings.json` خوانده می‌شوند.
برای تنظیم دستی، می‌توانید `config.example.json` را به `config.json` کپی کرده و ویرایش کنید:
- `live.enabled`: `true` (استریم لحظه‌ای حین نگه‌داشتن میان‌بر)
- `live.model`: `"gemini-3.5-transcribe-live"`
- `live.mode`: `"smart"` (پیشنهادی: حذف تپق و اصلاح وسط جمله با حفظ لحن) | `"verbatim"` (کلمه‌به‌کلمه)
- `live.custom_vocabulary`: آرایه‌ای از کلمات/اصطلاحات خاص یا نام‌ها (مثلاً `["Rust", "Gemini"]`) برای دقت بالاتر
- `proxy.mode`: `"auto"` (اول `proxy.url`، بعد متغیرهای محیطی، بعد پروکسی سیستم ویندوز مثل `127.0.0.1:10808`) | `"manual"` | `"direct"`
- `proxy.url`: آدرس پروکسی دلخواه (اختیاری؛ مثلاً `"http://127.0.0.1:10808"` یا `"socks5://127.0.0.1:10808"`)
- `proxy.require`: `true` (پیش‌فرض: همیشه فقط از پروکسی رد می‌شود و بدون پروکسی اتصال مستقیم برقرار نمی‌کند)
- `hotkey.trigger` را برای میان‌بر پیش‌فرض روی `ctrl_win` و برای استفاده از Alt روی `alt` بگذارید.
- `hotkey.alt`: `"left"` | `"right"` | `"both"`
- `hotkey.mode`: `"hold_or_double_tap"` (نگه‌داشتن یا دوبار زدن سریع برای قفل) | `"hold"` | `"toggle"`
- `sound.theme`: `"thock"` (پیش‌فرض، صدای تقه کیبورد) | `"click"` | `"classic"`
- `hud.position`: `"top"` | `"bottom"` | `"hidden"`

## پشتیبان اختیاری GapGPT

وقتی پروفایل Gemini فعال است، گزینهٔ `live.fallback_to_rest` روشن است و کلید پشتیبان را ذخیره کرده‌اید، برنامه در صورت خطا یا دریافت متن خالی، فایل صوتی همان دیکته را به [سرویس تبدیل گفتار GapGPT](https://api.gapgpt.ir/v1/audio/transcriptions) می‌فرستد. اگر تا ۱٫۵ ثانیه پس از ارسال برای پردازش نهایی پاسخی نرسد، درخواست پشتیبان هم آغاز می‌شود. اولین متن معتبر فقط یک بار درج می‌شود. در صورت شکست هر دو سرویس، مسیر قبلی Gemini REST برای دیکتهٔ زنده باقی می‌ماند.

مدل پشتیبان `gapgpt/whisper-1` است. در حالت تأخیر ممکن است هر دو سرویس هزینهٔ پردازش دریافت کنند. بدون کلید پشتیبان هیچ صدایی به GapGPT ارسال نمی‌شود.

برای ذخیرهٔ کلید با رمزگذاری DPAPI، دستورهای زیر را در PowerShell ویندوز با حساب خودتان اجرا کنید. کلید را فقط در اعلان مخفی وارد کنید. برای غیرفعال کردن پشتیبان، نام فایل `gapgpt.dpapi` را تغییر دهید.

</div>

```powershell
Add-Type -AssemblyName System.Security
$dir = Join-Path $env:LOCALAPPDATA 'Programs\Hex API'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$secret = Read-Host 'GapGPT API key' -AsSecureString
$ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
try {
    $bytes = [Text.Encoding]::UTF8.GetBytes([Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr).Trim())
    if ($bytes.Length -eq 0) { throw 'Empty key' }
    $blob = [Security.Cryptography.ProtectedData]::Protect($bytes, $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)
    [IO.File]::WriteAllBytes((Join-Path $dir 'gapgpt.dpapi'), $blob)
} finally {
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
    if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
    $secret.Dispose()
}
```

<div dir="rtl">

## نمایش و آزمون

نوار نقطه‌ای و متن زنده با ابزارهای داخلی ویندوز رسم می‌شوند. نقطه‌های زرد نشان می‌دهند میکروفون در حال آماده‌شدن است. برای پیش‌نمایش نوار، ابتدا برنامهٔ در حال اجرا را ببندید و سپس `target\release\hex-api.exe --preview-hud` را اجرا کنید. پس از پیش‌نمایش برنامه برای دیکته فعال می‌ماند.

برای اجرای آزمون‌ها از `cargo test --release --locked` استفاده کنید. آزمون شبکه به‌صورت پیش‌فرض اجرا نمی‌شود. فایل تنظیمات واقعی، کلیدها، فایل‌های DPAPI و گزارش‌های برنامه را در مخزن قرار ندهید.

</div>
