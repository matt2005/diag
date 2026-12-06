OpenCarDev-Diag desktop (read-only)
===================================

A window for reading from an OpenDIAG adapter: adapter info and voltage, a data
identifier (DID), trouble codes, current data, find ECUs, a scan, a listen-only CAN monitor, and a terminal.
It never clears codes, writes, flashes or resets anything. Every send is shown to you
first and runs only after you confirm it.

This is a build from the OpenCarDev-Diag source and has no installer. A Windows program is digitally
signed only if it was built with the project's signing certificate (right-click the .exe, Properties,
Digital Signatures); without that signature Windows SmartScreen may warn when you start it.
It has not been run on a vehicle. Do not connect an adapter to a vehicle without
authorization; use a bench setup first.

Windows (x86_64)
  Files:  opencardev-desktop.exe and WebView2Loader.dll. Keep them in the same folder.
  Needs:  the Microsoft Edge WebView2 Runtime (present on current Windows 10 and 11).
  J2534:  a 64-bit program can load only a 64-bit J2534 driver. The adapter list shows
          32-bit drivers greyed out with that reason. ELM327 needs no driver: it uses the
          OpenDIAG serial port.

Linux (x86_64)
  File:   opencardev-desktop
  Needs:  GTK 3 and WebKitGTK 4.1 (libgtk-3-0, libwebkit2gtk-4.1-0). J2534 drivers are
          Windows only here: use ELM327.

Third-party crates and their declared licences are listed in THIRD-PARTY-NOTICES.txt.
WebView2Loader.dll (Windows) is Microsoft's loader library, shipped unchanged from the
webview2-com-sys crate; it is under Microsoft's terms, not GPL.

Check what you downloaded against SHA256SUMS before you run it.
