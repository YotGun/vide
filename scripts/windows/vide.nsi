; vide installer (per-user, no admin). Built by scripts/release.sh:
;   makensis -DVERSION=.. -DSRCDIR=.. -DICON=.. -DOUTFILE=.. vide.nsi
Unicode true
SetCompressor lzma
RequestExecutionLevel user

!include "MUI2.nsh"

Name "vide ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\vide"
InstallDirRegKey HKCU "Software\vide" "InstallDir"
BrandingText "vide ${VERSION}"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\vide"
!define PROGID "vide.Video"
!define CAPABILITIES "Software\vide\Capabilities"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\vide.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "vide"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "vide installer"
VIAddVersionKey "LegalCopyright" "GPL-2.0-or-later"

; Registers "Open with vide" for one extension.
!macro AssocExt EXT
  WriteRegStr HKCU "${CAPABILITIES}\FileAssociations" ".${EXT}" "${PROGID}"
  WriteRegStr HKCU "Software\Classes\.${EXT}\OpenWithProgids" "${PROGID}" ""
  WriteRegStr HKCU "Software\Classes\Applications\vide.exe\SupportedTypes" ".${EXT}" ""
!macroend
!macro UnassocExt EXT
  DeleteRegValue HKCU "Software\Classes\.${EXT}\OpenWithProgids" "${PROGID}"
!macroend

Section "vide"
  SetOutPath "$INSTDIR"
  File "${SRCDIR}\vide.exe"
  File "${SRCDIR}\*.dll"
  File "${SRCDIR}\ffmpeg.exe"
  File "${SRCDIR}\ffprobe.exe"
  File "${SRCDIR}\THIRD-PARTY-NOTICES.txt"
  File "${SRCDIR}\VulkanRT-License.txt"
  File "${SRCDIR}\LICENSE.txt"
  File "${SRCDIR}\Inter-OFL.txt"
  File "${SRCDIR}\JetBrainsMono-OFL.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\vide.lnk" "$INSTDIR\vide.exe"

  WriteRegStr HKCU "Software\vide" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "vide"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "YotGun"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\vide.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; Advertise supported formats in Default Apps without changing the user's defaults.
  WriteRegStr HKCU "Software\RegisteredApplications" "vide" "${CAPABILITIES}"
  WriteRegStr HKCU "${CAPABILITIES}" "ApplicationName" "vide"
  WriteRegStr HKCU "${CAPABILITIES}" "ApplicationDescription" "Media player with frame-by-frame video trimming"
  WriteRegStr HKCU "${CAPABILITIES}" "ApplicationIcon" "$INSTDIR\vide.exe,0"
  WriteRegStr HKCU "Software\Classes\Applications\vide.exe" "FriendlyAppName" "vide"
  WriteRegStr HKCU "Software\Classes\${PROGID}\Application" "ApplicationName" "vide"
  WriteRegStr HKCU "Software\Classes\${PROGID}\Application" "ApplicationIcon" "$INSTDIR\vide.exe,0"
  WriteRegStr HKCU "Software\Classes\${PROGID}" "" "vide Video"
  WriteRegStr HKCU "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\vide.exe,0"
  WriteRegStr HKCU "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\vide.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\Applications\vide.exe\shell\open\command" "" '"$INSTDIR\vide.exe" "%1"'
  !insertmacro AssocExt mp4
  !insertmacro AssocExt m4v
  !insertmacro AssocExt mov
  !insertmacro AssocExt mkv
  !insertmacro AssocExt webm
  !insertmacro AssocExt avi
  !insertmacro AssocExt mpg
  !insertmacro AssocExt mpeg
  !insertmacro AssocExt ts
  !insertmacro AssocExt m2ts
  !insertmacro AssocExt mts
  !insertmacro AssocExt flv
  !insertmacro AssocExt wmv
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\vide.exe"
  ; The chosen folder may also contain DLLs belonging to other applications.
  Delete "$INSTDIR\vulkan-1.dll"
  Delete "$INSTDIR\VulkanRT-License.txt"
  Delete "$INSTDIR\libmpv-2.dll"
  Delete "$INSTDIR\avcodec-63.dll"
  Delete "$INSTDIR\avdevice-63.dll"
  Delete "$INSTDIR\avfilter-12.dll"
  Delete "$INSTDIR\avformat-63.dll"
  Delete "$INSTDIR\avutil-61.dll"
  Delete "$INSTDIR\swresample-7.dll"
  Delete "$INSTDIR\swscale-10.dll"
  Delete "$INSTDIR\ffmpeg.exe"
  Delete "$INSTDIR\ffprobe.exe"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.txt"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\Inter-OFL.txt"
  Delete "$INSTDIR\JetBrainsMono-OFL.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\vide.lnk"
  !insertmacro UnassocExt mp4
  !insertmacro UnassocExt m4v
  !insertmacro UnassocExt mov
  !insertmacro UnassocExt mkv
  !insertmacro UnassocExt webm
  !insertmacro UnassocExt avi
  !insertmacro UnassocExt mpg
  !insertmacro UnassocExt mpeg
  !insertmacro UnassocExt ts
  !insertmacro UnassocExt m2ts
  !insertmacro UnassocExt mts
  !insertmacro UnassocExt flv
  !insertmacro UnassocExt wmv
  DeleteRegKey HKCU "Software\Classes\${PROGID}"
  DeleteRegKey HKCU "Software\Classes\Applications\vide.exe"
  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegValue HKCU "Software\RegisteredApplications" "vide"
  DeleteRegKey HKCU "Software\vide"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd
