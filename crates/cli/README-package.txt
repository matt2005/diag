OpenCarDev-Diag command line (opencardev)
=========================================

The opencardev command: adapter listing, battery voltage, a TesterPresent scan and a
ReadDataByIdentifier read over an OpenDIAG adapter (J2534 or ELM327). Every send is shown to
you first and runs only after you confirm it (--yes skips the question, not the target list).
Run "opencardev --help" for every command and flag.

This is a build from the OpenCarDev-Diag source. It is not signed and has no installer.
It has not been run on a vehicle. Do not connect an adapter to a vehicle without
authorization; use a bench setup first.

Windows (32-bit, i686)
  File:   opencardev.exe
  Why 32-bit: J2534 drivers are 32-bit DLLs, and a program can load only a DLL of its own
          bitness. ELM327 needs no driver: it uses the OpenDIAG serial port.

Linux (x86_64)
  File:   opencardev
  J2534:  pass --driver with libopendiag.so. ELM327 needs no driver.

Third-party crates and their declared licences are listed in THIRD-PARTY-NOTICES.txt.

Check what you downloaded against SHA256SUMS before you run it.
