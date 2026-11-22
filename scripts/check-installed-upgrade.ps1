[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $InstallerPath,
    [Parameter(Mandatory)]
    [string] $ExpectedVersion
)

$ErrorActionPreference = 'Stop'
$InstallerPath = (Resolve-Path -LiteralPath $InstallerPath).Path
$root = Join-Path ([IO.Path]::GetTempPath()) "Arkos smoke $([Guid]::NewGuid())"
$installDir = Join-Path $root 'Program'
$testHome = Join-Path $root 'Data'
$binary = Join-Path $installDir 'arkos.exe'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{A7E4C91B-3F2D-4B8E-9A61-7C3D5E2F1B84}_is1'
$quietArgs = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/NORESTARTAPPLICATIONS')
$previousHome = $env:ARKOS_HOME

function Read-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    if ($null -ne $key) {
        try {
            $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        } finally {
            $key.Dispose()
        }
    }
}

function Invoke-Inno([string] $Path, [string[]] $Arguments) {
    $process = Start-Process -FilePath $Path -ArgumentList $Arguments -PassThru -Wait
    if ($process.ExitCode -ne 0) {
        throw "$Path exited with code $($process.ExitCode)."
    }
}

function Invoke-Arkos([string[]] $Arguments) {
    $lines = & $binary @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "arkos $($Arguments -join ' ') exited with code $LASTEXITCODE."
    }
    $lines -join "`n"
}

function Test-InstalledArkos([string] $UpdatePolicy) {
    $version = Invoke-Arkos -Arguments @('--version')
    if ($version -cne "arkos $ExpectedVersion") {
        throw "Expected arkos $ExpectedVersion, received '$version'."
    }

    $paths = ConvertFrom-Json -InputObject (Invoke-Arkos -Arguments @('paths', '--json'))
    if ($paths.home -ine $testHome) {
        throw 'Installed Arkos did not resolve the smoke test data directory.'
    }

    $update = ConvertFrom-Json -InputObject (Invoke-Arkos -Arguments @('update', '--status', '--json'))
    if ($update -isnot [PSCustomObject]) {
        throw 'Installed Arkos did not return an update status object.'
    }
    if ($UpdatePolicy -and $update.policy -cne $UpdatePolicy) {
        throw "Expected update policy '$UpdatePolicy', received '$($update.policy)'."
    }

    if (-not (Test-Path -LiteralPath $uninstallKey)) {
        throw 'The per-user uninstall registration is missing.'
    }
    $installedVersion = (Get-ItemProperty -LiteralPath $uninstallKey).DisplayVersion
    if ($installedVersion -cne $ExpectedVersion) {
        throw "The uninstall registration reports version '$installedVersion'."
    }
    $pathEntries = @( (Read-UserPath) -split ';' | Where-Object { $_ -ieq $installDir } )
    if ($pathEntries.Count -ne 1) {
        throw 'Expected one Arkos entry in the user PATH.'
    }
}

function Find-Uninstaller {
    if (Test-Path -LiteralPath $installDir) {
        Get-ChildItem -LiteralPath $installDir -Filter 'unins*.exe' -File
    }
}

$previousPath = Read-UserPath
if (Test-Path -LiteralPath $uninstallKey) {
    throw 'The smoke test needs a Windows account without a per-user Arkos installation.'
}
try {
    New-Item -ItemType Directory -Path $testHome -Force | Out-Null
    $env:ARKOS_HOME = $testHome
    $sentinel = Join-Path $testHome 'keep-on-uninstall.txt'
    Set-Content -LiteralPath $sentinel -Value 'keep'

    $firstInstall = $quietArgs + @('/CURRENTUSER', "/DIR=`"$installDir`"", '/TASKS=addtopath', "/LOG=`"$root\install.log`"")
    Invoke-Inno -Path $InstallerPath -Arguments $firstInstall
    Test-InstalledArkos

    Set-Content -LiteralPath (Join-Path $testHome 'arkos.toml') -Value 'update_check = "off"' -Encoding Ascii
    $upgrade = $quietArgs + @('/CURRENTUSER', '/TASKS=addtopath,dailyupdate', "/LOG=`"$root\upgrade.log`"")
    Invoke-Inno -Path $InstallerPath -Arguments $upgrade
    Test-InstalledArkos -UpdatePolicy 'off'

    $uninstaller = @(Find-Uninstaller)
    if ($uninstaller.Count -ne 1) {
        throw 'Expected one uninstaller after the upgrade.'
    }
    Invoke-Inno -Path $uninstaller[0].FullName -Arguments $quietArgs
    if ((Test-Path -LiteralPath $installDir) -or (Test-Path -LiteralPath $uninstallKey)) {
        throw 'Uninstall left program files or the per-user uninstall registration.'
    }
    if ((Read-UserPath) -cne $previousPath) {
        throw 'Uninstall did not restore the user PATH.'
    }
    if (-not (Test-Path -LiteralPath $sentinel)) {
        throw 'Silent uninstall removed Arkos user data.'
    }
} catch {
    foreach ($log in @('install.log', 'upgrade.log')) {
        $path = Join-Path $root $log
        if (Test-Path -LiteralPath $path) {
            Get-Content -LiteralPath $path | Write-Host
        }
    }
    throw
} finally {
    try {
        foreach ($uninstaller in @(Find-Uninstaller)) {
            Invoke-Inno -Path $uninstaller.FullName -Arguments $quietArgs
        }
    } catch {
        Write-Warning "Smoke test cleanup failed. $_"
    } finally {
        $env:ARKOS_HOME = $previousHome
        if (Test-Path -LiteralPath $root) {
            Remove-Item -LiteralPath $root -Recurse -Force
        }
    }
}
