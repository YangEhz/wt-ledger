# Install wt-ledger (wtl.exe) on Windows from GitHub Releases.
# Usage: irm https://raw.githubusercontent.com/YangEhz/wt-ledger/main/install.ps1 | iex

function Install-WtLedger {
    $ErrorActionPreference = 'Stop'
    $prevProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'

    try {
        try {
            [Net.ServicePointManager]::SecurityProtocol = `
                [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        } catch {
            # Ignore on runtimes where TLS 1.2+ is already enforced.
        }

        $repo = 'YangEhz/wt-ledger'
        $target = 'x86_64-pc-windows-msvc'
        $archive = "wt-ledger-$target.zip"
        $baseUrl = "https://github.com/$repo/releases/latest/download"

        $installDir = if ($env:WT_LEDGER_INSTALL_DIR -and $env:WT_LEDGER_INSTALL_DIR.Trim()) {
            $env:WT_LEDGER_INSTALL_DIR.Trim()
        } else {
            if (-not $env:LOCALAPPDATA) {
                throw 'Cannot determine LOCALAPPDATA; set $env:WT_LEDGER_INSTALL_DIR explicitly.'
            }
            Join-Path $env:LOCALAPPDATA 'wt-ledger\bin'
        }

        $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("wt-ledger-install-" + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

        try {
            $zipPath = Join-Path $tmpDir $archive
            $shaPath = Join-Path $tmpDir "$archive.sha256"
            $extractDir = Join-Path $tmpDir 'extract'

            Write-Host "Downloading $archive from $repo..."
            Invoke-WebRequest -Uri "$baseUrl/$archive" -OutFile $zipPath -UseBasicParsing
            Invoke-WebRequest -Uri "$baseUrl/$archive.sha256" -OutFile $shaPath -UseBasicParsing

            Write-Host 'Verifying SHA-256 checksum...'
            $expectedRaw = (Get-Content -Path $shaPath -Raw).Trim()
            $expectedHash = ($expectedRaw -split '\s+')[0].ToLowerInvariant()
            if (-not $expectedHash -or $expectedHash -notmatch '^[0-9a-f]{64}$') {
                throw "Invalid checksum file content: $expectedRaw"
            }
            $actualHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actualHash -ne $expectedHash) {
                throw "Checksum mismatch! expected=$expectedHash actual=$actualHash"
            }

            Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
            $srcExe = Join-Path $extractDir 'wtl.exe'
            if (-not (Test-Path $srcExe)) {
                throw 'wtl.exe was not found in the downloaded archive.'
            }

            New-Item -ItemType Directory -Force -Path $installDir | Out-Null
            $destExe = Join-Path $installDir 'wtl.exe'
            Copy-Item -Path $srcExe -Destination $destExe -Force
            Write-Host "Installed wtl to $destExe"

            $normalizedInstall = $installDir.TrimEnd('\', '/')
            $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
            $userEntries = @()
            if ($userPath) {
                $userEntries = $userPath -split ';' | Where-Object { $_ -and $_.Trim() }
            }
            $inUserPath = $userEntries | Where-Object {
                $_.Trim().TrimEnd('\', '/') -ieq $normalizedInstall
            }

            if (-not $inUserPath) {
                $newUserPath = if ($userEntries.Count -gt 0) {
                    ($userEntries + $installDir) -join ';'
                } else {
                    $installDir
                }
                [Environment]::SetEnvironmentVariable('Path', $newUserPath, 'User')
                $env:Path = "$installDir;$env:Path"
                Write-Host "Added $installDir to your User PATH. Please reopen your terminal for PATH changes to take effect."
            }
        } finally {
            Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    } finally {
        $ProgressPreference = $prevProgress
    }
}

Install-WtLedger
