# Package the offline runtime next to the Windows executable. No network at runtime.
param([string]$Source, [string]$Destination)
$ErrorActionPreference='Stop'
$worker=Join-Path $Destination 'worker'
New-Item -ItemType Directory -Force $worker | Out-Null
$pkg=Join-Path $Source 'node_modules/@browsermt/bergamot-translator'
if ((Get-Content "$pkg/package.json" -Raw|ConvertFrom-Json).version -ne '0.4.9'){throw 'Bergamot 0.4.9 required'}
$expected=@{
'model.faen.intgemm.alphas.bin'='aa326306c177e11129de5bfeba518abc499c0b6005492766748a9c9ea6f4c712'
'lex.50.50.faen.s2t.bin'='4828cb060bd4375f8aabb85fed39c18aca52b738838394546f2ddbf707a6f28e'
'vocab.faen.spm'='bf36943053883d6c0fc98c2985f676a0a37042e796bad0e3df0a813d9d5393f4'
}
foreach ($name in $expected.Keys) {
 if ((Get-FileHash "$Source/$name").Hash -ne $expected[$name]) {throw "Bad model file $name"}
 Copy-Item "$Source/$name" $Destination
}
Copy-Item (Get-Command node.exe).Source "$Destination/node.exe"
Copy-Item "$PSScriptRoot/run.mjs" $Destination
Copy-Item "$pkg/translator.js" "$Destination/translator.mjs"
Copy-Item "$pkg/worker/bergamot-translator-worker.*" $worker
'{"type":"commonjs"}' | Set-Content "$worker/package.json" -Encoding ascii
(Get-Content "$pkg/worker/translator-worker.js" -Raw).Replace('readFile(url.pathname)','readFile(url)') | Set-Content "$worker/translator-worker.js" -Encoding utf8
