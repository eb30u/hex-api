<div dir="rtl">

# Hex API 0.3.0 | دیکتهٔ فارسی و انگلیسی و ترجمهٔ آفلاین

**[دانلود بستهٔ کامل Windows x64](https://github.com/eb30u/hex-api/releases/latest/download/Hex-API-Windows-x64.zip)** · [نسخه‌ها و SHA-256](https://github.com/eb30u/hex-api/releases/latest)

با انتخاب آیکون تلگرام، صدا روی دستگاه به متن تبدیل می‌شود. برای خروجی انگلیسی، کلید Shift را هم نگه دارید. مدل فارسی و انگلیسی TinyASR داخل فایل اجرایی و مترجم فارسی به انگلیسی Mozilla Bergamot همراه آن در پوشهٔ `bergamot` قرار دارد. هر دو در ZIP هستند. نصب جداگانه، اینترنت، حساب تلگرام و کلید API برای حالت محلی لازم نیست. Gemini و GapGPT اختیاری‌اند.

## راه‌اندازی در ویندوز

1. از بخش **Assets** فایل `Hex-API-Windows-x64.zip` را بگیرید و با **Extract All** تمام محتویاتش را در پوشه‌ای قابل نوشتن استخراج کنید. فایل‌های Source code مخصوص توسعه‌دهنده‌ها هستند.
2. در پوشهٔ `Hex-API` برنامهٔ `hex-api.exe` را اجرا کنید. پوشهٔ `bergamot` را کنارش نگه دارید. برنامه در پس‌زمینه اجرا می‌شود و فایل تنظیمات را در همین مسیر می‌سازد.
3. در Notepad کلیک کنید. **Ctrl + Win** را نگه دارید، آیکون تلگرام را انتخاب کنید و صحبت کنید. با رها کردن کلیدها متن در محل نشانگر وارد می‌شود. در صورت نیاز، دسترسی میکروفون برای برنامه‌های دسکتاپ را در تنظیمات ویندوز فعال کنید.

## میان‌برها

| میان‌بر | کاربرد |
| --- | --- |
| **Ctrl + Win** | نگه دارید، صحبت کنید و برای درج متن رها کنید. |
| **Ctrl + Win + Shift** | هنگام صحبت نگه دارید و برای دریافت ترجمهٔ انگلیسی رها کنید. |
| **Ctrl + Win + Z** | در کادر مقصد بگیرید و رها کنید تا آخرین صدای ناموفق به صورت محلی دوباره به متن تبدیل شود. |
| **Esc** | لغو ضبط |
| دو بار فشردن سریع **Ctrl + Win** | ضبط بدون نگه داشتن کلیدها؛ برای پایان دوباره میان‌بر را بزنید. |

### اولین ترجمه

ابتدا تلگرام را انتخاب کنید. در کادر مقصد **Ctrl + Win + Shift** را نگه دارید و بگویید «فردا ساعت سه و نیم بهم زنگ بزن». متن زنده به زبان اصلی است. پس از رها کردن کلیدها، نمونهٔ خروجی انگلیسی «Call me tomorrow at half past three.» است. کیفیت به صدا و جمله بستگی دارد.

مترجم تنها پس از پایان ضبط اجرا می‌شود و پیش از درج متن بسته می‌شود. دیکتهٔ عادی مترجم را اجرا نمی‌کند. اگر فایل‌های مترجم ناقص باشند، مسیر محلی به سرویس ابری تغییر نمی‌کند. در حالت‌های Gemini و GapGPT ترجمه از طریق Gemini انجام می‌شود و به اینترنت و کلید Gemini نیاز دارد.

## ارتقا از نسخهٔ قبلی

بعد از پایان ضبط، برنامه را از Task Manager ببندید. از پوشهٔ قبلی نسخهٔ پشتیبان بگیرید. فایل `hex-api.exe` و پوشهٔ کامل `bergamot` را از بستهٔ جدید در همان مسیر قبلی قرار دهید. فایل شخصی `config.json` و فایل‌های `.dpapi` را حفظ کنید. اگر مسیر عوض نشده، میان‌بر شروع خودکار همچنان کار می‌کند.

## واژه‌نامه و بازیابی

در پنجرهٔ Run مسیر `%LOCALAPPDATA%\Hex API` را باز کنید. بعد از اولین ضبط، فایل `dictionary.txt` را با UTF-8 ویرایش کنید. هر سطر مثل `گیت هاب|گیتهاب=GitHub` شکل‌های شنیداری را به املای دلخواه تبدیل می‌کند. [نمونهٔ آماده](dictionary.example.txt)

اگر پردازش یا درج متن شکست بخورد، برنامه تلاش می‌کند صدا را با حفاظت ویندوز در فایل `failed-*.dpapi` همان پوشه ذخیره کند. بازیابی با TinyASR متن اصلی را وارد می‌کند و پس از موفقیت فایل بازیابی حذف می‌شود. برای پاک‌کردن دستی، فقط فایل‌های ناموفق موردنظر را حذف کنید. این فایل‌ها، کلیدها و تنظیمات خصوصی را منتشر نکنید.

## انتخاب مدل

هنگام ضبط روی دایرهٔ مشکی کنار کپسول صدا کلیک کنید. منوی عمودی با سه لوگو باز می‌شود. برای انتخاب سریع، هنگام نگه داشتن میان‌بر عدد ردیف بالای صفحه‌کلید را بزنید.

| کلید | موتور | پردازش | نمایش متن |
| --- | --- | --- | --- |
| ۱ | GapGPT Whisper | ابری، کلید اختیاری GapGPT | بعد از ضبط |
| ۲ | Gemini Live | ابری، کلید اختیاری Gemini | زنده و نهایی |
| ۳ | TinyASR تلگرام | روی دستگاه، بدون کلید | زنده و نهایی |

در اولین اجرا TinyASR انتخاب می‌شود. آخرین انتخاب در حساب ویندوز شما ذخیره می‌شود و در اجرای بعدی هم فعال است. اگر مدل ذخیره‌شده در دسترس نباشد، برنامه با TinyASR شروع می‌کند. **مدل را قبل از گفتن جمله انتخاب کنید.** تغییر مدل وسط ضبط، بخش قبلی را کنار می‌گذارد. صدایی که پیش‌تر به Gemini Live رسیده، قبلاً ارسال شده است. در حالت محلی صدا روی دستگاه پردازش می‌شود. برنامه بین دو سرویس ابری به‌صورت خودکار جابه‌جا نمی‌شود.

## تنظیمات محلی

در [نمونهٔ تنظیمات](config.example.json) مقدار `tinyasr.language` برابر `auto` است. برای دیکتهٔ تک‌زبانه از `fa` یا `en` استفاده کنید. برای گفتار ترکیبی فارسی و انگلیسی گزینهٔ خودکار را نگه دارید. اولین پیش‌نمایش ممکن است تا تشخیص زبان کمی طول بکشد. مدل هنگام نیاز بارگذاری می‌شود و با رفتن به موتور ابری پس از پایان پردازش جاری آزاد می‌شود.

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

روی ویندوز x64 با Rust پایدار، MSVC Build Tools و Windows SDK و Node.js x64 نسخهٔ 24.13.0 همراه npm، در ریشهٔ مخزن دستورهای زیر را اجرا کنید.

</div>

```powershell
cargo test --release --locked -- --skip overlay_cycle_without_capture
cargo build --release --locked
.\resources\bergamot\prepare.ps1
cargo test --release --locked offline_bundle -- --ignored
```

<div dir="rtl">

فایل اجرایی و پوشهٔ `bergamot` از مسیر `target/release` را کنار هم کپی کنید. اسکریپت ساخت به اینترنت نیاز دارد و SHA-256 فایل‌های موزیلا را بررسی می‌کند. [منابع و مجوزها](resources/bergamot/NOTICE.md) سورس و وزن‌های لازم [TinyASR](vendor/tinyasr/README.md) از [نسخهٔ مشخص بالادستی](https://github.com/dkaraush/tinyasr/tree/39021c5372df3d311c9968583c60331e03ab097b) همراه مخزن هستند. مدل تشخیص گفتار `en-fa` با TinyLID و Silero VAD استفاده می‌شود. نسخهٔ ترکیبی با مجوز [GPL-3.0-or-later](LICENSE) عرضه می‌شود. [منابع نشان‌ها](resources/picker/NOTICE.txt)

</div>
