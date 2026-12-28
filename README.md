<div dir="rtl">

# Hex API • دیکتهٔ فارسی و انگلیسی برای ویندوز

با نگه داشتن **Ctrl + Win** صحبت کنید. بعد از رها کردن کلیدها، Hex متن را در محل نشانگر وارد می‌کند.

**[دانلود مستقیم برای Windows x64](https://github.com/eb30u/hex-api/releases/latest/download/hex-api.exe)** · [صفحهٔ انتشار و SHA-256](https://github.com/eb30u/hex-api/releases/latest)

**TinyASR بخش اجباری نصب و موتور پیش‌فرض است.** مدل فارسی و انگلیسی تلگرام داخل فایل اجرایی قرار دارد. با همین یک فایل می‌توانید آفلاین شروع کنید. Gemini و GapGPT دو گزینهٔ مستقل و اختیاری‌اند.

## شروع در سه مرحله

1. فایل `hex-api.exe` را در پوشه‌ای با امکان نوشتن قرار دهید. برای ارتقا، پس از پایان دیکته از Task Manager نسخهٔ قبلی را ببندید و فقط فایل اجرایی را عوض کنید. فایل خصوصی `config.json` را نگه دارید.
2. برنامه را اجرا کنید. در پس‌زمینه منتظر میان‌بر می‌ماند. در اولین اجرا تنظیمات کنار برنامه ساخته می‌شود. اگر میکروفون کار نکرد، در تنظیمات حریم خصوصی ویندوز دسترسی برنامه‌های دسکتاپ به میکروفون را فعال کنید.
3. در Notepad کلیک کنید، **Ctrl + Win** را نگه دارید و یک جمله بگویید. برای لغو، **Esc** بزنید. دو بار فشردن سریع میان‌بر ضبط بدون نگه داشتن کلیدها را فعال می‌کند. برای پایان، دوباره همان ترکیب را بزنید.

## انتخاب مدل

هنگام ضبط روی دایرهٔ مشکی کنار کپسول صدا کلیک کنید. منوی عمودی با سه لوگو باز می‌شود. برای انتخاب سریع، هنگام نگه داشتن میان‌بر عدد ردیف بالای صفحه‌کلید را بزنید.

| کلید | موتور | پردازش | نمایش متن |
| --- | --- | --- | --- |
| ۱ | GapGPT Whisper | ابری، کلید اختیاری GapGPT | بعد از ضبط |
| ۲ | Gemini Live | ابری، کلید اختیاری Gemini | زنده و نهایی |
| ۳ | TinyASR تلگرام | روی دستگاه، بدون کلید | زنده و نهایی |

هر بار که برنامه اجرا می‌شود، TinyASR انتخاب اولیه است. تا زمان خروج، آخرین انتخاب به خاطر می‌ماند. **مدل را قبل از گفتن جمله انتخاب کنید.** تغییر مدل وسط ضبط، بخش قبلی را کنار می‌گذارد. صدایی که پیش‌تر به Gemini Live رسیده، قبلاً ارسال شده است. در حالت محلی صدا روی دستگاه پردازش می‌شود. برنامه بین دو سرویس ابری به‌صورت خودکار جابه‌جا نمی‌شود.

## تنظیمات محلی

در [نمونهٔ تنظیمات](config.example.json) مقدار `tinyasr.language` برابر `auto` است. برای دیکتهٔ تک‌زبانه از `fa` یا `en` استفاده کنید. تشخیص خودکار در هر ضبط یک زبان را انتخاب می‌کند. اولین پیش‌نمایش ممکن است تا تشخیص زبان کمی طول بکشد. مدل هنگام نیاز بارگذاری می‌شود و با رفتن به موتور ابری پس از پایان پردازش جاری آزاد می‌شود.

برای جابه‌جایی کپسول، `hud.position` را به `top` یا `bottom` تغییر دهید. فایل تنظیمات را با UTF-8 ذخیره کنید. برنامه در حالت بیکار هر دو ثانیه تغییرات را بررسی می‌کند.

## اتصال ابری اختیاری

فقط برای استفاده از سرویس ابری به اینترنت و اعتبار همان سرویس نیاز دارید. تنظیم اولیهٔ `proxy.require` برابر `true` است. اگر پروکسی ندارید و اتصال مستقیم می‌خواهید، در بخش `proxy` مقدار `mode` را `direct` و `require` را `false` بگذارید. برای پروکسی سیستم از `auto` و برای آدرس دلخواه از `manual` و فیلد `url` استفاده کنید.

### Gemini Live

از [Google AI Studio](https://aistudio.google.com/apikey) کلید بگیرید. در `config.json` فقط مقدار بخش `cloud_stt` را با شیء زیر جایگزین کنید و کلید خودتان را به جای `YOUR_GEMINI_API_KEY` بگذارید.

</div>

```json
{
  "selected": "gemini",
  "profiles": [{
    "id": "gemini",
    "name": "Gemini",
    "provider": "gemini",
    "endpoint": "https://generativelanguage.googleapis.com/v1beta",
    "model": "gemini-3.5-transcribe",
    "language": "",
    "api_keys": ["YOUR_GEMINI_API_KEY"]
  }]
}
```

<div dir="rtl">

برای پیش‌نمایش زنده، `live.enabled` را روشن و `live.language_codes` را روی `[]` بگذارید تا زبان خودکار تشخیص داده شود. در صورت شکست Live، گزینهٔ `live.fallback_to_rest` امکان تلاش مجدد با Gemini را می‌دهد. کلید Gemini در فایل تنظیمات به صورت متن ساده ذخیره می‌شود. فایل شخصی را منتشر نکنید.

### GapGPT Whisper

برای این گزینه فقط کلید GapGPT لازم است.

1. وارد [پنل API گپ‌جی‌پی‌تی](https://gapgpt.ir/login?api=true) شوید. در بخش کلیدهای API، کلید شخصی بسازید و دسترسی و اعتبار حساب را بررسی کنید.
2. **PowerShell** را با همان حساب ویندوزی که Hex API را اجرا می‌کند باز کنید. کل قطعهٔ زیر را یکجا کپی و اجرا کنید.
3. وقتی پیام `GapGPT API key` ظاهر شد، کلید را همان‌جا وارد کنید و Enter بزنید. ورودی مخفی است. کلید GapGPT را داخل فایل JSON یا متن دستورها ننویسید.

</div>

```powershell
& {
    $ErrorActionPreference = 'Stop'
    Add-Type -AssemblyName System.Security
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\Hex API'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $path = Join-Path $dir 'gapgpt.dpapi'
    $secret = Read-Host 'GapGPT API key' -AsSecureString
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
    $bytes = $null
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes([Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr).Trim())
        if ($bytes.Length -eq 0) { throw 'Empty key' }
        $blob = [Security.Cryptography.ProtectedData]::Protect($bytes, $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)
        [IO.File]::WriteAllBytes($path, $blob)
        Write-Output "Saved $path"
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
        if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
        $secret.Dispose()
    }
}
```

<div dir="rtl">

پیام `Saved` یعنی کلید با DPAPI ویندوز برای همین حساب ذخیره شده است. اعتبار کلید هنگام درخواست از سرویس مشخص می‌شود. حتی اگر فایل اجرایی جای دیگری باشد، مسیر کلید همیشه `%LOCALAPPDATA%\Programs\Hex API\gapgpt.dpapi` است.

برای **تعویض کلید** همین دستور را دوباره اجرا کنید. برای **غیرفعال کردن فقط GapGPT** نام فایل را به `gapgpt.dpapi.disabled` تغییر دهید. برای فعال‌سازی دوباره، نام قبلی را برگردانید.


## رفع اشکال و اجرای خودکار

- **پنجره‌ای باز نشد** — در یک کادر متنی میان‌بر را امتحان کنید. اگر نسخهٔ دیگری در حال اجراست ابتدا آن را ببندید.
- **آیکون خاکستری است** — تنظیمات یا کلید همان سرویس را بررسی کنید. گزارش خطا در `logs/hex-api.log` کنار برنامه قرار دارد.
- **اجرای خودکار** — با Win + R مسیر `shell:startup` را باز کنید و میان‌بر فایل اجرایی را در آن قرار دهید.

## ساخت از سورس

روی ویندوز x64 با Rust پایدار، MSVC Build Tools و Windows SDK، در ریشهٔ مخزن دستورهای زیر را اجرا کنید.

</div>

```powershell
cargo test --release --locked -- --skip overlay_cycle_without_capture
cargo build --release --locked
```

<div dir="rtl">

خروجی در `target/release/hex-api.exe` قرار می‌گیرد. سورس و وزن‌های لازم [TinyASR](vendor/tinyasr/README.md) از [نسخهٔ مشخص بالادستی](https://github.com/dkaraush/tinyasr/tree/39021c5372df3d311c9968583c60331e03ab097b) همراه مخزن هستند. مدل تشخیص گفتار `en-fa` با TinyLID و Silero VAD استفاده می‌شود. نسخهٔ ترکیبی با مجوز [GPL-3.0-or-later](LICENSE) عرضه می‌شود. [منابع نشان‌ها](resources/picker/NOTICE.txt)

</div>
