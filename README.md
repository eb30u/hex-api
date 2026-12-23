<div dir="rtl">

# Hex API برای ویندوز

**[دانلود مستقیم فایل اجرایی برای ویندوز ۶۴ بیتی](https://github.com/eb30u/hex-api/releases/latest/download/hex-api.exe)** · [صفحهٔ ریلیز و کد صحت فایل](https://github.com/eb30u/hex-api/releases/latest)

در هر کادر متنی، **Ctrl + Win** را نگه دارید، حرف بزنید و کلیدها را رها کنید. Hex API هنگام صحبت متن زنده را نمایش می‌دهد و در پایان، متن نهایی را در محل مکان‌نما می‌گذارد.

برای شروع، یک میکروفون، اینترنت و کلید شخصی **Gemini** با دسترسی به مدل گفتار لازم دارید. **GapGPT اختیاری است.** فایل اجرایی آماده است و نیازی به نصب Rust ندارید.

> **حریم خصوصی** — صدا برای تبدیل به متن به سرویس ابری فرستاده می‌شود. اگر پشتیبان را فعال کنید، ممکن است همان صدا به هر دو سرویس ارسال شود و هر دو هزینه بگیرند. برای استفاده از مدل محلی، [نسخهٔ کامل Hex](https://github.com/eb30u/hex) را ببینید.

## ۱. دانلود و اجرای اولیه

1. از لینک بالای صفحه، `hex-api.exe` را بگیرید. آن را در پوشه‌ای ثابت و قابل‌نوشتن مثل `%LOCALAPPDATA%\Programs\Hex API` بگذارید. اگر پوشه وجود ندارد، آن را بسازید.
2. فایل را اجرا کنید. **باز نشدن پنجرهٔ اصلی طبیعی است.** برنامه در پس‌زمینه اجرا می‌شود. در Task Manager، بخش **Details**، دنبال `hex-api.exe` بگردید.
3. فایل `config.json` را کنار برنامه پیدا کنید. اگر آن را نمی‌بینید، [فایل نمونه](config.example.json) را در همان پوشه با نام `config.json` ذخیره کنید. در File Explorer نمایش پسوند فایل‌ها را روشن کنید تا نام فایل اشتباهاً `config.json.txt` نشود.

اگر قبلاً در Hex پروفایل گفتار ساخته‌اید، ابتدا مرحلهٔ ۴ را امتحان کنید. در تنظیمات اولیه، وقتی فهرست پروفایل‌ها خالی است و `import_hex_settings` روشن است، برنامه تلاش می‌کند پروفایل‌ها را از `%APPDATA%\hex\settings.json` بخواند.

## ۲. گرفتن کلید Gemini و وارد کردن آن

1. به [صفحهٔ کلیدهای Google AI Studio](https://aistudio.google.com/apikey) بروید و وارد حساب گوگل شوید.
2. **Create API key** را بزنید. یک پروژه را انتخاب یا ایجاد کنید و کلید را کپی کنید. اگر پروژه‌تان در فهرست نیست، [راهنمای رسمی گوگل](https://ai.google.dev/gemini-api/docs/api-key) را ببینید.
3. `config.json` را با Notepad باز کنید. اگر تنظیمات قبلی دارید، ابتدا از آن نسخهٔ پشتیبان خصوصی بگیرید. برای راه‌اندازی از صفر، تمام محتوای فایل را با نمونهٔ زیر جایگزین کنید.
4. فقط عبارت `YOUR_GEMINI_API_KEY` را با کلید خودتان عوض کنید. **گیومه‌های انگلیسی دو طرف کلید را نگه دارید.** فایل را با کدگذاری UTF-8 ذخیره کنید.

</div>

```json
{
  "hotkey": { "trigger": "ctrl_win", "mode": "hold_or_double_tap" },
  "sound": { "enabled": true, "theme": "thock", "volume": 0.5 },
  "hud": { "position": "top" },
  "audio": { "device": null, "release_when_idle": true },
  "paste": { "copy_only": false, "keep_on_clipboard": false },
  "live": {
    "enabled": true,
    "model": "gemini-3.5-transcribe-live",
    "mode": "smart",
    "custom_vocabulary": [],
    "fallback_to_rest": true
  },
  "proxy": { "mode": "auto", "url": null, "require": true },
  "import_hex_settings": false,
  "cloud_stt": {
    "selected": "gemini-fa",
    "profiles": [
      {
        "id": "gemini-fa",
        "name": "Gemini Persian",
        "provider": "gemini",
        "endpoint": "https://generativelanguage.googleapis.com/v1beta",
        "model": "gemini-3.5-transcribe",
        "language": "fa",
        "api_keys": ["YOUR_GEMINI_API_KEY"]
      }
    ]
  }
}
```

<div dir="rtl">

این نمونه برای فارسی است. برای تشخیص خودکار زبان، مقدار `"language": "fa"` را به `"language": ""` تغییر دهید. برای چند کلید Gemini، آن‌ها را به شکل `"api_keys": ["KEY_1", "KEY_2"]` وارد کنید. برنامه کلیدها را به نوبت انتخاب می‌کند.

**کلید Gemini در فایل تنظیمات به‌صورت متن ساده ذخیره می‌شود.** فایل واقعی، تصویر آن و گزارش‌های حاوی اطلاعات شخصی را در گیت‌هاب یا چت عمومی نفرستید. اگر کلیدی منتشر شد، آن را در پنل سرویس لغو کنید و کلید تازه بگیرید.

## ۳. اتصال و پروکسی

نمونهٔ بالا به پروکسی نیاز دارد. اگر پروکسی سیستم فعال است، ابتدا همان حالت `auto` را امتحان کنید. برای تغییر روش اتصال، فقط مقدار بخش `proxy` را مطابق جدول عوض کنید.

| وضعیت اتصال | مقدار بخش `proxy` |
| --- | --- |
| تشخیص خودکار پروکسی | `{"mode":"auto","url":null,"require":true}` |
| پروکسی دستی با آدرس و پورت نمونه | `{"mode":"manual","url":"http://127.0.0.1:10808","require":true}` |
| اتصال مستقیم در صورت دسترسی به سرویس | `{"mode":"direct","url":null,"require":false}` |

در حالت دستی، آدرس و پورت واقعی پروکسی خودتان را بگذارید. در حالت مستقیم حتماً `require` را هم به `false` تغییر دهید. برنامه هنگام بیکاری تقریباً هر دو ثانیه تغییرات فایل را بررسی می‌کند.

## ۴. اولین دیکته

1. Notepad را باز کنید و داخل صفحه کلیک کنید. کلیدهای **Ctrl** و **Win** را با هم نگه دارید.
2. نقطه‌های زرد یعنی میکروفون در حال آماده‌شدن است. با ظاهر شدن موج صدا بگویید «سلام، این اولین آزمایش من است.»
3. کلیدها را رها کنید و تا درج متن، پنجرهٔ مقصد را عوض نکنید. برنامه پس از درج متن تلاش می‌کند محتوای قبلی کلیپ‌بورد را برگرداند.

برای ضبط بدون نگه‌داشتن کلیدها، **Ctrl + Win** را دو بار سریع بزنید. برای پایان، یک بار دیگر همان ترکیب را بزنید. **Esc** ضبط جاری را لغو می‌کند. سقف هر دیکته پنج دقیقه است.

## ۵. فعال‌سازی اختیاری GapGPT Whisper

ابتدا مطمئن شوید دیکته با Gemini کار می‌کند. وقتی `live.fallback_to_rest` روی `true` باشد و کلید پشتیبان را ذخیره کرده باشید، خطا یا پاسخ خالی Gemini باعث ارسال فوری صدای ضبط‌شده به مدل `gapgpt/whisper-1` می‌شود. اگر پاسخ نهایی Gemini تا **۱٫۵ ثانیه** پس از شروع پردازش نهایی نرسد، درخواست پشتیبان هم آغاز می‌شود. این زمان، مهلت شروع پشتیبان است. زمان دریافت متن به سرویس و سرعت اتصال بستگی دارد.

اولین متن معتبر فقط یک بار درج می‌شود. اگر هر دو مسیر شکست بخورند، برنامه برای دیکتهٔ زنده مسیر Gemini REST را هم امتحان می‌کند.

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

## تنظیمات پرکاربرد

| هدف | تغییر در `config.json` |
| --- | --- |
| استفاده از Alt چپ | در `hotkey`، مقدار `trigger` را `"alt"` و `alt` را `"left"` بگذارید. برای سمت راست `"right"` و برای هر دو `"both"` را انتخاب کنید. |
| ضبط فقط هنگام نگه‌داشتن کلید | `hotkey.mode` را روی `"hold"` بگذارید. برای شروع و پایان با یک بار فشردن، `"toggle"` را انتخاب کنید. |
| ثبت کلمه‌به‌کلمه | `live.mode` را از `"smart"` به `"verbatim"` تغییر دهید. حالت هوشمند تپق‌ها و اصلاح‌های وسط جمله را پاک‌سازی می‌کند. |
| بهبود تشخیص نام‌ها | در `live.custom_vocabulary` واژه‌ها را به شکل `["تهران", "Hex API"]` وارد کنید. |
| تغییر جای نشانگر | برای `hud.position` یکی از `"top"`، `"bottom"` یا `"hidden"` را بگذارید. |
| تغییر یا قطع صدای بازخورد | برای `sound.theme` یکی از `"thock"`، `"click"` یا `"classic"` را انتخاب کنید. برای قطع صدا `sound.enabled` را `false` کنید. |
| فقط کپی کردن متن | `paste.copy_only` را `true` کنید و خودتان با **Ctrl + V** متن را بچسبانید. |

## اجرای خودکار و به‌روزرسانی

- **اجرای خودکار** — با **Win + R** مسیر `shell:startup` را باز کنید و یک میان‌بر به `hex-api.exe` در آن پوشه قرار دهید. برای لغو، همان میان‌بر را بردارید.
- **توقف** — پس از پایان دیکته، در Task Manager روی `hex-api.exe` بزنید و **End task** را انتخاب کنید.
- **به‌روزرسانی** — برنامه را ببندید، [آخرین فایل اجرایی](https://github.com/eb30u/hex-api/releases/latest/download/hex-api.exe) را جایگزین فایل قبلی کنید و دوباره اجرا کنید. فایل تنظیمات و کلید پشتیبان را نگه دارید.

## رفع اشکال

| مشکل | چه چیزی را بررسی کنم؟ |
| --- | --- |
| برنامه در Task Manager دیده نمی‌شود | نام و پسوند `config.json`، گیومه‌ها و ویرگول‌های JSON را بررسی کنید. از ویرگول انگلیسی استفاده کنید و بعد از آخرین عضو ویرگول نگذارید. |
| میان‌بر واکنش ندارد | در Notepad امتحان کنید. مطمئن شوید `hud.position` مخفی نیست و میان‌بر انتخابی با برنامهٔ دیگری تداخل ندارد. |
| صدا دریافت نمی‌شود | در تنظیمات ویندوز، دسترسی برنامه‌های دسکتاپ به میکروفون و دستگاه ورودی پیش‌فرض را بررسی کنید. برای استفاده از آن دستگاه، `audio.device` را `null` بگذارید. |
| نوار ظاهر می‌شود ولی متنی نمی‌رسد | پروکسی، اعتبار کلید، سهمیه و دسترسی به مدل را بررسی کنید. مقدار `selected` باید با `id` پروفایل یکسان باشد. |
| متن دیده می‌شود اما درج نمی‌شود | کادر مقصد را فعال نگه دارید. برای تشخیص مشکل، حالت `copy_only` را امتحان کنید. |
| پشتیبان اجرا نمی‌شود | حساب ویندوز، فایل `gapgpt.dpapi` و مقدار `live.fallback_to_rest` را بررسی کنید. اگر Gemini به‌موقع پاسخ معتبر بدهد، هیچ درخواستی به GapGPT نمی‌رود. |

گزارش اجرا در `logs\hex-api.log` کنار فایل اجرایی است. برای بررسی شروع برنامه دنبال `dictation listener ready` و برای تشخیص سوئیچ به پشتیبان دنبال `switching to GapGPT` بگردید. پیش از اشتراک‌گذاری، اطلاعات خصوصی را حذف کنید.

## ساخت از سورس برای توسعه‌دهندگان

روی ویندوز با Rust و ابزار ساخت MSVC، از پوشهٔ اصلی پروژه دستورهای زیر را اجرا کنید. آزمون شبکه در اجرای عادی غیرفعال است.

</div>

```powershell
cargo test --release --locked
cargo build --release --locked -j 2
```

<div dir="rtl">

فایل اجرایی در `target\release\hex-api.exe` ساخته می‌شود. برای پیش‌نمایش نوار فارسی، ابتدا نمونهٔ در حال اجرا را ببندید و سپس `target\release\hex-api.exe --preview-hud` را اجرا کنید. پس از پیش‌نمایش، برنامه برای دیکته فعال می‌ماند.

</div>
