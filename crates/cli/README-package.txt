OpenCarDev-Diag command line (opencardev)
=========================================

The opencardev command: adapter listing, battery voltage, a TesterPresent scan and a
ReadDataByIdentifier read over an OpenDIAG adapter (J2534 or ELM327), and a listen-only CAN monitor
over the ELM327 serial port ("opencardev monitor"). Every send is shown to
you first and runs only after you confirm it (--yes skips the question, not the target list).
Run "opencardev --help" for every command and flag.

This is a build from the OpenCarDev-Diag source and has no installer. A Windows program is digitally
signed only if it was built with the project's signing certificate (right-click the .exe, Properties,
Digital Signatures); without that signature Windows SmartScreen may warn when you start it.
It has not been run on a vehicle. Do not connect an adapter to a vehicle without
authorization; use a bench setup first.

Windows (two builds; this archive's name says which)
  File:   opencardev.exe
  A program can load only a J2534 driver DLL of its own bitness, so there are two builds:
  windows-x86 (32-bit): loads 32-bit drivers, which is what most third-party J2534
          drivers are, and the OpenDIAG 32-bit driver.
  windows-x64 (64-bit): loads 64-bit drivers, such as the OpenDIAG x64 driver. Its "adapters"
          command also lists the 32-bit drivers it finds, but it cannot load them.
  Whichever build you use, voltage, scan and read-did refuse any driver that is not the
  OpenDIAG driver. ELM327 needs no driver: it uses the OpenDIAG serial port, in either build.
  The 64-bit build has not yet been run against a driver.

Linux (x86_64)
  File:   opencardev
  J2534:  pass --driver with libopendiag.so. ELM327 needs no driver.

Third-party crates and their declared licences are listed in THIRD-PARTY-NOTICES.txt.

Check what you downloaded against SHA256SUMS before you run it.
