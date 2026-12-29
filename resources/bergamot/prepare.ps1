# Build-time model acquisition only. End users need no downloads.
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '../../target/release'
$src = Join-Path $root 'bergamot-input'
New-Item -ItemType Directory -Force $src | Out-Null
Copy-Item "$PSScriptRoot/package*.json" $src
npm.cmd ci --prefix $src --ignore-scripts --no-audit --no-fund
if ($LASTEXITCODE) {throw 'Bergamot dependency installation failed'}
$attachments = @{
 'model.faen.intgemm.alphas.bin'='f4aff749-de66-43df-864e-0593eb932a5a.bin'
 'lex.50.50.faen.s2t.bin'='7b4ebd8f-771e-4324-86b4-17c6fb7d34fc.bin'
 'vocab.faen.spm'='b6d1420e-9622-4f1f-8997-6731d8a9fd73.spm'
}
foreach ($name in $attachments.Keys) {
 $url="https://firefox-settings-attachments.cdn.mozilla.net/main-workspace/translations-models/$($attachments[$name])"
 curl.exe --retry 3 -fsSL $url -o "$src/$name"
 if ($LASTEXITCODE) {throw "Download failed for $name"}
}
& "$PSScriptRoot/package.ps1" $src "$root/bergamot"
