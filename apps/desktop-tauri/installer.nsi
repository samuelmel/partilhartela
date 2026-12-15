Unicode True
!ifndef VERSION
  !define VERSION "2.2.0"
!endif
!ifndef EXE_PATH
  !define EXE_PATH "C:\pt-target\release\partilhartela.exe"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "C:\pt-target\release\bundle\nsis\PartilharTela_${VERSION}_x64-setup.exe"
!endif

Name "PartilharTela"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\PartilharTela"
InstallDirRegKey HKCU "Software\PartilharTela" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

Page directory
Page instfiles

Section "PartilharTela"
  SetOutPath "$INSTDIR"
  File /oname=PartilharTela.exe "${EXE_PATH}"

  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\PartilharTela" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PartilharTela" "DisplayName" "PartilharTela"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PartilharTela" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PartilharTela" "UninstallString" '"$INSTDIR\Uninstall.exe"'

  ; Protocolo partilhartela://
  WriteRegStr HKCU "Software\Classes\partilhartela" "" "URL:PartilharTela Protocol"
  WriteRegStr HKCU "Software\Classes\partilhartela" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\partilhartela\shell\open\command" "" '"$INSTDIR\PartilharTela.exe" "%1"'

  CreateDirectory "$SMPROGRAMS\PartilharTela"
  CreateShortcut "$SMPROGRAMS\PartilharTela\PartilharTela.lnk" "$INSTDIR\PartilharTela.exe"
  CreateShortcut "$DESKTOP\PartilharTela.lnk" "$INSTDIR\PartilharTela.exe"
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\PartilharTela\PartilharTela.lnk"
  RMDir "$SMPROGRAMS\PartilharTela"
  Delete "$DESKTOP\PartilharTela.lnk"
  Delete "$INSTDIR\PartilharTela.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Classes\partilhartela"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PartilharTela"
  DeleteRegKey HKCU "Software\PartilharTela"
SectionEnd
