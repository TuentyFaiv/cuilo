# Installs cuilo from https://dl.cuilo.dev
#
#   irm https://dl.cuilo.dev/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://dl.cuilo.dev/install.ps1))) -Version 2.0.0
#
# Environment:
#   CUILO_VERSION             the version (default: the newest stable release, or the newest
#                               pre-release while there is no stable one)
#   CUILO_INSTALL             the folder (default ~\.cuilo)
#   CUILO_NO_MODIFY_PATH=1    leave the user PATH alone
#   CUILO_REQUIRE_SIGNATURE=1 refuse to install unless OpenSSL checks the signature
#   CUILO_OPENSSL             the OpenSSL that checks it, 3.5 or later (default: openssl, else Git for
#                               Windows' own)
param(
	[string]$Version = $env:CUILO_VERSION
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($PSVersionTable.PSVersion.Major -lt 6) {
	[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}

$DownloadUrl = 'https://dl.cuilo.dev'
$Repo = 'TuentyFaiv/cuilo'
$ReleaseKey = 'ml-dsa-87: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'

# HTTPS only (the URLs above), no redirects.
function Get-File([string]$Uri, [string]$OutFile) {
	Invoke-WebRequest -UseBasicParsing -MaximumRedirection 0 -Uri $Uri -OutFile $OutFile
}

$machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$arch = switch ($machine) {
	'AMD64' { 'x86_64' }
	'ARM64' { 'aarch64' }
	default { throw "cuilo has no Windows build for $machine" }
}
$target = "$arch-pc-windows-msvc"
$binary = "cuilo-$target.exe"
$installDir = if ($env:CUILO_INSTALL) { $env:CUILO_INSTALL } else { Join-Path $HOME '.cuilo' }
$bin = Join-Path $installDir 'bin'
$tmp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $tmp | Out-Null

# An OpenSSL that checks ML-DSA-87 signatures, 3.5 or later: CUILO_OPENSSL, else the first that can of openssl and the
# one Git for Windows ships; $null without one.
function Find-OpenSsl {
	$candidates = if ($env:CUILO_OPENSSL) {
		@($env:CUILO_OPENSSL)
	} else {
		@('openssl', "$env:ProgramFiles\Git\mingw64\bin\openssl.exe", "$env:ProgramFiles\Git\usr\bin\openssl.exe")
	}
	foreach ($candidate in $candidates) {
		$command = Get-Command $candidate -ErrorAction SilentlyContinue
		if ($command -and ((& $command.Source list -signature-algorithms 2>$null) -match 'ML-DSA-87')) {
			return $command.Source
		}
	}
	return $null
}

# Checks the signature file "$File.sig" with $OpenSsl: the release key signed $File with $Comment. The key signs the
# file's first three lines followed by the signed file.
function Assert-Signature([string]$OpenSsl, [string]$File, [string]$Comment) {
	$name = Split-Path -Leaf $File
	$lines = [IO.File]::ReadAllText("$File.sig") -split "`n"
	if ($lines[0] -ne 'cuilo signature 1') { throw "$name.sig is not a cuilo signature" }
	if ($lines[1] -ne "key $ReleaseKey") { throw "$name is not signed by the cuilo release key" }
	if ($lines[2] -ne "comment $Comment") {
		throw "$name is signed as ``$($lines[2] -replace '^comment ', '')``, not as $Comment"
	}
	$header = [Text.Encoding]::UTF8.GetBytes("$($lines[0])`n$($lines[1])`n$($lines[2])`n")
	$content = [IO.File]::ReadAllBytes($File)
	$message = [IO.File]::Create((Join-Path $tmp 'message'))
	try {
		$message.Write($header, 0, $header.Length)
		$message.Write($content, 0, $content.Length)
	} finally {
		$message.Dispose()
	}
	$encoded = $lines[3] -replace '^signature ', ''
	$signature = [Convert]::FromBase64String($encoded)
	[IO.File]::WriteAllBytes((Join-Path $tmp 'signature'), $signature)
	# The release key as DER: the SubjectPublicKeyInfo header of an ML-DSA-87 key, then the key.
	$spki = [byte[]](0x30, 0x82, 0x0a, 0x32, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13, 0x03, 0x82, 0x0a, 0x21, 0x00)
	$key = [Convert]::FromBase64String($ReleaseKey.Substring('ml-dsa-87:'.Length))
	[IO.File]::WriteAllBytes((Join-Path $tmp 'release-key.der'), [byte[]]($spki + $key))
	& $OpenSsl pkeyutl -verify -pubin -keyform DER -inkey (Join-Path $tmp 'release-key.der') -rawin `
		-in (Join-Path $tmp 'message') -sigfile (Join-Path $tmp 'signature') *> $null
	if ($LASTEXITCODE -ne 0) { throw "$name is not signed by the cuilo release key" }
}

# The version a channel file names, or '' when the channel has no release yet.
function Get-Channel([string]$Name) {
	$file = Join-Path $tmp $Name
	try { Get-File "$DownloadUrl/$Name" $file } catch { return '' }
	return ((Get-Content -TotalCount 1 -Path $file) -as [string]).Trim()
}

try {
	if (-not $Version) {
		$Version = Get-Channel 'latest'
		if (-not $Version) {
			$Version = Get-Channel 'latest-pre'
			if (-not $Version) { throw "could not find the latest release at $DownloadUrl" }
			Write-Output "No stable release yet; installing the pre-release $Version."
		}
	}
	$Version = $Version.TrimStart('v')
	if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { throw "``$Version`` is not a cuilo version" }
	$base = "$DownloadUrl/v$Version"

	$download = Join-Path $tmp $binary
	$sums = Join-Path $tmp 'SHA256SUMS'
	Get-File "$base/$binary" $download
	Get-File "$base/SHA256SUMS" $sums
	$expected = Get-Content $sums | ForEach-Object {
		$digest, $name = $_ -split '\s+', 2
		if ($name -and $name.TrimStart('*') -eq $binary) { $digest.ToLowerInvariant() }
	} | Select-Object -First 1
	if (-not $expected) { throw "SHA256SUMS does not list $binary" }
	$actual = (Get-FileHash -Algorithm SHA256 -Path $download).Hash.ToLowerInvariant()
	if ($actual -ne $expected) { throw "$binary does not match SHA256SUMS (expected $expected, got $actual)" }

	$openssl = Find-OpenSsl
	if ($ReleaseKey -and $openssl) {
		Get-File "$base/$binary.sig" "$download.sig"
		Assert-Signature $openssl $download "cuilo $Version $binary"
		$checked = 'ML-DSA-87 signature and SHA-256 checked'
	} elseif ($env:CUILO_REQUIRE_SIGNATURE -eq '1') {
		if (-not $ReleaseKey) { throw 'this install script has no release key, so it cannot check the signature' }
		throw 'CUILO_REQUIRE_SIGNATURE=1 needs OpenSSL 3.5 or later, which checks ML-DSA-87 signatures'
	} else {
		$checked = 'SHA-256 checked; with OpenSSL 3.5 or later it checks the signature too'
	}

	New-Item -ItemType Directory -Force -Path $bin | Out-Null
	$exe = Join-Path $bin 'cuilo.exe'
	# A running cuilo.exe cannot be overwritten, but it can be moved aside.
	if (Test-Path $exe) { Move-Item -Force -Path $exe -Destination (Join-Path $bin '.cuilo.exe.old') }
	Move-Item -Force -Path $download -Destination $exe
	$receipt = [ordered]@{ installer = 'install.ps1'; version = $Version; target = $target }
	$receipt | ConvertTo-Json | Set-Content -Encoding UTF8 -Path (Join-Path $bin 'cuilo-install.json')

	$installed = & $exe --version
	if ($LASTEXITCODE -ne 0) { throw 'the installed binary does not run' }
	Write-Output "Installed $installed to $bin ($checked)."

	$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
	$onPath = ($userPath -split ';') -contains $bin
	if (-not $onPath -and $env:CUILO_NO_MODIFY_PATH -ne '1') {
		$newPath = if ($userPath) { "$bin;$userPath" } else { $bin }
		[Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
		Write-Output "Added $bin to your user PATH; open a new terminal to use cuilo."
	} elseif (-not $onPath) {
		Write-Output "Add $bin to your PATH to use cuilo."
	}
	Write-Output "Check where it was built with:`n  gh attestation verify $exe --repo $Repo"
} finally {
	Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
}
