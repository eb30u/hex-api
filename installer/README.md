# Windows installer

Use NSIS 3.11 on Windows with a clean release staging directory. Build the release executable and prepare the translator as described in the root README. Use the matching Node license for the Node executable you package. Do not use a personal installation as staging input.

From the repository root, with makensis on PATH and the example staging folder empty, run:

```powershell
$stage = Join-Path $PWD "target/setup-input"
New-Item -ItemType Directory -Force "$stage/licenses" | Out-Null
Copy-Item target/release/hex-api.exe,README.md,LICENSE,dictionary.example.txt $stage
Copy-Item target/release/bergamot $stage -Recurse
Copy-Item resources/bergamot/NOTICE.md "$stage/licenses/Bergamot.md"
Copy-Item resources/picker/NOTICE.txt "$stage/licenses/Icons.txt"
Copy-Item vendor/tinyasr/LICENSE "$stage/licenses/TinyASR.txt"
$version = & "$stage/bergamot/node.exe" -v
curl.exe -fsSL "https://raw.githubusercontent.com/nodejs/node/$version/LICENSE" -o "$stage/licenses/Node.txt"
curl.exe -fsSL https://raw.githubusercontent.com/mozilla/firefox-translations-models/main/LICENSE -o "$stage/licenses/MPL-2.0.txt"
makensis.exe "/DOUT=$PWD\target" "/DPAYLOAD=$stage" installer/hex.nsi
Get-FileHash target/Hex-API-Setup-x64.exe
```

The installer uses an explicit file list and installs for the current user. Close Hex before updating. Silent installation with /S does not launch Hex. Uninstall preserves personal data.
