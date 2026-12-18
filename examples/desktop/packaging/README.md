# Desktop packaging examples

These scripts package the experimental desktop starter. They produce a Linux
tarball with a freedesktop launcher and scalable icon, and a portable Windows
ZIP containing the built executable. The Windows ZIP is the initial
distribution path; an MSI or MSIX installer is not provided.

## Linux tarball

Build the GTK entrypoint on x86-64 Linux, then stage it with the desktop entry
and icon:

~~~sh
lumen build examples/desktop/main_linux.lm -o build/lumen-notes
sh examples/desktop/packaging/linux/package.sh lumen-notes org.lumen.notes build/lumen-notes dist
~~~

The target system needs GTK4 runtime libraries and a graphical desktop session.
To install the tarball system-wide, extract it at the filesystem root:

~~~sh
sudo tar -C / -xzf dist/lumen-notes-linux-x86_64.tar.gz
~~~

The executable is installed in /usr/bin; the launcher and icon are installed
under /usr/share. desktop-file-utils is optional and enables validation
during packaging. The name and application ID are template-specific values;
use a reverse-DNS ID that is unique to your app.

## Windows ZIP

Build the Win32 entrypoint on Windows (or cross-build it from Linux with a
MinGW-w64 sysroot), then create a portable ZIP using Windows PowerShell 5 or
newer:

~~~powershell
lumen build examples/desktop/main_windows.lm --windows-gui -o build/LumenNotes.exe
./examples/desktop/packaging/windows/package.ps1 -Executable build/LumenNotes.exe -Name LumenNotes -Version 0.1.0 -OutputDirectory dist
~~~

The archive contains the executable and a short README. Win32 controls use
system libraries, so no GTK runtime or separate Lumen runtime installation is
needed. Choose a product name and version for your release.
