# Makes the setup file for Windows: a release, the licenses of all that is in it, and Rune's
# packaging around both. Needs no administrator, and sends nothing anywhere.
#
#   pwsh scripts/installer.ps1
#
# It isn't signed. `rune bundle --help` says which variables a certificate goes in.

$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

function Invoke-Tool([string]$Name) {
    & $Name @args
    if ($LASTEXITCODE) { throw "$Name failed with $LASTEXITCODE" }
}

$meta = Invoke-Tool cargo metadata --format-version 1 --locked --no-default-features --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$target = $meta.target_directory
$out = Join-Path $target 'installer'
$null = New-Item -ItemType Directory -Force $out

# ── Rune's packaging tool, of the same revision as the rest of it ──
$rev = [regex]::Match((Get-Content Cargo.toml -Raw), 'rev = "([0-9a-f]{40})"').Groups[1].Value
$tools = Join-Path $target "tools-$($rev.Substring(0, 7))"
$rune = Join-Path $tools 'bin\rune.exe'
if (-not (Test-Path $rune)) {
    Invoke-Tool cargo install --git https://github.com/anomalyco/rune --rev $rev rune-cli --locked --root $tools --target-dir "$tools\build"
}

# ── Halo ──
# With Microsoft's runtime inside: Windows comes without it.
$flags = $env:RUSTFLAGS
$env:RUSTFLAGS = '-C target-feature=+crt-static'
try { Invoke-Tool cargo build --release --locked --no-default-features --target-dir "$target\next" }
finally { $env:RUSTFLAGS = $flags }
$exe = "$target\next\release\halo.exe"
$text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe))
if ($text -match '(?i)vcruntime140[_0-9]*\.dll') { throw "$exe needs $($Matches[0]), which Windows comes without" }

# ── Licenses ──
$packages = @{}; $nodes = @{}
$meta.packages | ForEach-Object { $packages[$_.id] = $_ }
$meta.resolve.nodes | ForEach-Object { $nodes[$_.id] = $_ }
$found = @{}
$next = [Collections.Generic.Queue[string]]::new()
$next.Enqueue($meta.resolve.root)
while ($next.Count) {
    $id = $next.Dequeue()
    if ($found.ContainsKey($id)) { continue }
    $found[$id] = $packages[$id]
    # Not what only builds or tests it.
    $nodes[$id].deps | Where-Object { $_.dep_kinds.kind -contains $null } | ForEach-Object { $next.Enqueue($_.pkg) }
}
# Each text once, with everything it is for.
$texts = [ordered]@{ (Get-Content assets/fonts/OFL.txt -Raw).Trim() = @('JetBrains Mono (font)') }
foreach ($p in $found.Values | Where-Object source | Sort-Object name) {
    $folder = Split-Path $p.manifest_path
    $files = @()
    # A package of a larger project has its license at the top of that.
    while ($folder -and -not $files) {
        $files = @(Get-ChildItem $folder -File | Where-Object Name -match '^(licen[sc]e|copying|notice|unlicense|third.party)')
        if (Test-Path "$folder\.git") { break }
        $folder = Split-Path $folder
    }
    if (-not $files) { throw "$($p.name) comes without a license text" }
    foreach ($file in $files) {
        $words = (Get-Content $file -Raw).Replace("`r", '').Trim()
        $texts[$words] = @($texts[$words]) + "$($p.name) $($p.version)" | Where-Object { $_ }
    }
}
$vt100 = (Get-Content vendor/vt100/LICENSE -Raw).Replace("`r", '').Trim()
$texts[$vt100] = @($texts[$vt100]) + 'vt100, changed for Halo' | Where-Object { $_ }
$line = '=' * 80
$licenses = "What Halo is made of, and the terms it comes under.`n" + (($texts.GetEnumerator() | ForEach-Object {
            "`n$line`n$(($_.Value | Select-Object -Unique) -join ', ')`n$line`n`n$($_.Key)`n"
        }) -join '')
[IO.File]::WriteAllText("$out\licenses.txt", $licenses)

# ── The setup file ──
Invoke-Tool $rune bundle --format win-setup --bin-path $exe --resource "$out\licenses.txt:licenses.txt" --out-dir $out
Get-ChildItem $out -Filter *setup.exe | ForEach-Object {
    '{0}  {1:n1} MB  sha256 {2}' -f $_.FullName, ($_.Length / 1MB), (Get-FileHash $_).Hash.ToLower()
}
