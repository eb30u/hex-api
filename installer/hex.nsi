Unicode true
RequestExecutionLevel user
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\HexAPI"
Name "Hex API 0.3.0"
OutFile "${OUT}\Hex-API-Setup-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\Hex API"
InstallDirRegKey HKCU "${KEY}" "InstallLocation"
SetCompressor zlib
VIProductVersion "0.3.0.0"
VIAddVersionKey "ProductName" "Hex API"
VIAddVersionKey "FileDescription" "Hex API offline setup for Windows x64"
VIAddVersionKey "FileVersion" "0.3.0"
VIAddVersionKey "LegalCopyright" "Hex API contributors"
!define MUI_ICON "..\resources\windows\hex.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\hex-api.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro CheckIdle
  System::Call 'kernel32::OpenEventW(i 0x100000, i 0, w "Local\hex.api.stt.instance") p.r0'
  ${If} $0 != 0
    System::Call 'kernel32::CloseHandle(p r0)'
    MessageBox MB_OK|MB_ICONEXCLAMATION "Finish dictation, close hex-api.exe in Task Manager and try again." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK "Windows x64 is required." /SD IDOK
    Abort
  ${EndIf}
  !insertmacro CheckIdle
FunctionEnd
Function un.onInit
  !insertmacro CheckIdle
FunctionEnd

Section "Hex API + TinyASR + Mozilla Bergamot" Core
  SectionIn RO
  !insertmacro CheckIdle
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "${PAYLOAD}\hex-api.exe"
  File "${PAYLOAD}\README.md"
  File "${PAYLOAD}\LICENSE"
  File "${PAYLOAD}\dictionary.example.txt"
  SetOutPath "$INSTDIR\licenses"
  File "${PAYLOAD}\licenses\Bergamot.md"
  File "${PAYLOAD}\licenses\Icons.txt"
  File "${PAYLOAD}\licenses\MPL-2.0.txt"
  File "${PAYLOAD}\licenses\Node.txt"
  File "${PAYLOAD}\licenses\TinyASR.txt"
  SetOutPath "$INSTDIR\bergamot"
  File "${PAYLOAD}\bergamot\node.exe"
  File "${PAYLOAD}\bergamot\run.mjs"
  File "${PAYLOAD}\bergamot\translator.mjs"
  File "${PAYLOAD}\bergamot\model.faen.intgemm.alphas.bin"
  File "${PAYLOAD}\bergamot\vocab.faen.spm"
  File "${PAYLOAD}\bergamot\lex.50.50.faen.s2t.bin"
  SetOutPath "$INSTDIR\bergamot\worker"
  File "${PAYLOAD}\bergamot\worker\bergamot-translator-worker.js"
  File "${PAYLOAD}\bergamot\worker\bergamot-translator-worker.wasm"
  File "${PAYLOAD}\bergamot\worker\package.json"
  File "${PAYLOAD}\bergamot\worker\translator-worker.js"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall-Hex-API.exe"
  CreateShortcut "$SMPROGRAMS\Hex API.lnk" "$INSTDIR\hex-api.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "Hex API"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "0.3.0"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\hex-api.exe"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall-Hex-API.exe"'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
SectionEnd

Section /o "Start Hex API when I sign in" Startup
  IfFileExists "$SMSTARTUP\Hex API.lnk" +2
  CreateShortcut "$SMSTARTUP\Hex API.lnk" "$INSTDIR\hex-api.exe"
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Delete "$SMSTARTUP\Hex API.lnk"
  Delete "$SMPROGRAMS\Hex API.lnk"
  DeleteRegKey HKCU "${KEY}"
  Delete "$INSTDIR\dictionary.example.txt"
  Delete "$INSTDIR\hex-api.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\bergamot\lex.50.50.faen.s2t.bin"
  Delete "$INSTDIR\bergamot\model.faen.intgemm.alphas.bin"
  Delete "$INSTDIR\bergamot\node.exe"
  Delete "$INSTDIR\bergamot\run.mjs"
  Delete "$INSTDIR\bergamot\translator.mjs"
  Delete "$INSTDIR\bergamot\vocab.faen.spm"
  Delete "$INSTDIR\bergamot\worker\bergamot-translator-worker.js"
  Delete "$INSTDIR\bergamot\worker\bergamot-translator-worker.wasm"
  Delete "$INSTDIR\bergamot\worker\package.json"
  Delete "$INSTDIR\bergamot\worker\translator-worker.js"
  Delete "$INSTDIR\licenses\Bergamot.md"
  Delete "$INSTDIR\licenses\Icons.txt"
  Delete "$INSTDIR\licenses\MPL-2.0.txt"
  Delete "$INSTDIR\licenses\Node.txt"
  Delete "$INSTDIR\licenses\TinyASR.txt"
  Delete "$INSTDIR\Uninstall-Hex-API.exe"
  RMDir "$INSTDIR\bergamot\worker"
  RMDir "$INSTDIR\bergamot"
  RMDir "$INSTDIR\licenses"
  RMDir "$INSTDIR"
SectionEnd
