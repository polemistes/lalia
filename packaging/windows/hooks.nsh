; SPDX-License-Identifier: GPL-3.0-or-later
; Copyright (C) 2026 Robert Emil Berge
;
; What the Windows installer does besides Tauri's own steps: it tells Windows
; that Lalia can open mail links (mailto:). Lalia is then among the choices
; under Default apps in the system's settings; it never makes itself the
; default. Removed again with the program.

!define LALIA_CLASS "Lalia.mailto"

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\${LALIA_CLASS}" "" "Mail link"
  WriteRegStr SHCTX "Software\Classes\${LALIA_CLASS}" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\${LALIA_CLASS}\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\${LALIA_CLASS}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  WriteRegStr SHCTX "Software\Lalia\Capabilities" "ApplicationName" "Lalia"
  WriteRegStr SHCTX "Software\Lalia\Capabilities" "ApplicationDescription" "Mail client for organizing, sorting and filtering"
  WriteRegStr SHCTX "Software\Lalia\Capabilities\URLAssociations" "mailto" "${LALIA_CLASS}"
  WriteRegStr SHCTX "Software\RegisteredApplications" "Lalia" "Software\Lalia\Capabilities"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue SHCTX "Software\RegisteredApplications" "Lalia"
  DeleteRegKey SHCTX "Software\Lalia\Capabilities"
  DeleteRegKey /ifempty SHCTX "Software\Lalia"
  DeleteRegKey SHCTX "Software\Classes\${LALIA_CLASS}"
!macroend
