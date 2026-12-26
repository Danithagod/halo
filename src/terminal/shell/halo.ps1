if (-not $global:__halo -and $ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') {
  $global:__halo = @{ prompt = $function:prompt; read = $function:PSConsoleHostReadLine; ran = $false; head = ''; line = $null; key = ''; last = $null; own = $false }
  if ($env:HALO_KEY) { $global:__halo.key = 'halo=' + $env:HALO_KEY + ';' }
  $global:__halo.branch = {
    param($at)
    while ($at) {
      $git = [IO.Path]::Combine($at, '.git')
      if ([IO.Directory]::Exists($git)) { break }
      if ([IO.File]::Exists($git)) {
        $to = [IO.File]::ReadAllText($git).Trim() -replace '^gitdir: ', ''
        if ($to -match '^[\\/][\\/?]') { return }
        $git = [IO.Path]::Combine($at, $to)
        break
      }
      $at = [IO.Path]::GetDirectoryName($at)
    }
    if ($at) {
      $head = [IO.File]::ReadAllText([IO.Path]::Combine($git, 'HEAD')).Trim()
      if ($head.StartsWith('ref: ')) { $head -replace '^ref: (refs/heads/)?', '' } else { $head.Substring(0, 7) }
    }
  }
  $global:__halo.style = {
    param($code)
    $halo = $global:__halo; $set = @('')
    try {
      if ($env:HALO_PROMPT -and [IO.File]::Exists($env:HALO_PROMPT)) { $set = [IO.File]::ReadAllLines($env:HALO_PROMPT) }
    } catch {}
    if ($set.Count -lt 5) { $set = @('') }
    $look = $set[0] + [int]($code -ne 0)
    if ($halo.head -ne $look -and ($set[0] -or $halo.line)) {
      $halo.head = $look
      try {
        if (-not $halo.line) { $own = Get-PSReadLineOption; $halo.line = @($own.ExtraPromptLineCount, $own.PromptText) }
        $above, $end = $halo.line
        if ($set[0]) {
          $above, $fine, $bad = $set[0].Split([char]9)
          $end = $(if ($code) { $bad } else { $fine }), $bad
        }
        Set-PSReadLineOption -ExtraPromptLineCount ([int]$above)
        if ($end) { Set-PSReadLineOption -PromptText $end }
      } catch {}
    }
    if (-not $set[0]) { return }
    $dir = $PWD.ProviderPath; $git = ''; $sep = [IO.Path]::DirectorySeparatorChar
    if ($PWD.Provider.Name -eq 'FileSystem') { try { $git = & $halo.branch $dir } catch {} } else { $dir = $PWD.Path }
    if ($git.Length -gt 32) { $git = $git.Substring(0, 31) + [char]0x2026 }
    if ($HOME -and ($dir -eq $HOME -or $dir.StartsWith($HOME + $sep, 'OrdinalIgnoreCase'))) { $dir = '~' + $dir.Substring($HOME.Length) }
    $parts = $dir.TrimEnd($sep).Split($sep)
    $name = $parts[-1]
    if (-not $name) { $name = $dir }
    if ($parts.Count -gt 4) { $dir = [string][char]0x2026 + $sep + ($parts[-3..-1] -join $sep) }
    $text = $set[1 + [int][bool]$git + 2 * [int]($code -ne 0)].Replace([char]11, [char]10)
    $i = 0
    foreach ($value in $dir, $name, $git, $code) {
      $i++
      $text = $text.Replace([string][char]$i, ([string]$value -replace '[\x00-\x1f\x7f]', ''))
    }
    $text
  }
  function global:prompt {
    $ok = $?; Set-StrictMode -Off
    $halo = $global:__halo; $code = $global:LASTEXITCODE; $osc = [string][char]27 + ']'; $end = [string][char]7; $out = ''; $key = $halo.key
    # The code of an older program is still the same object, also if a new one has the same number.
    $new = $code -and -not [object]::ReferenceEquals($code, $halo.last)
    # A prompt around this one, like that of a Python environment, hides what $? was.
    if ($new -and $MyInvocation.InvocationName -ne 'prompt') { $ok = $false }
    $status = $(if ($ok) { 0 } elseif ($new) { $code } else { 1 })
    $shown = 0
    if ($halo.ran) {
      $halo.ran = $false; $shown = $status
      $out = $osc + '133;D;' + $key + $status + $end
    }
    if ($PWD.Provider.Name -eq 'FileSystem') {
      $out += $osc + '7;' + $key + 'file:///' + [uri]::EscapeDataString($PWD.ProviderPath.TrimStart('/')) + $end
    }
    [Console]::Write($out + $osc + '133;A;' + $key + $end)
    $text = & $halo.style $shown
    if ($text) {
      # Its title would stay as it is from here on.
      if ($halo.own) { $halo.own = $false; [Console]::Write($osc + '0;' + $end) }
    } else {
      $halo.own = $true
      if (-not $ok) { Write-Error '-' -ErrorAction Ignore }
      $text = & $halo.prompt
    }
    $global:LASTEXITCODE = $halo.last = $code
    ($text -join '') + $osc + '133;B;' + $key + $end
  }
  if ($global:__halo.read) {
    function global:PSConsoleHostReadLine {
      $line = & $global:__halo.read
      $typed = ([string]$line).Trim()
      if ($typed) {
        $global:__halo.ran = $true
        try { $typed = [uri]::EscapeDataString($typed.Substring(0, [Math]::Min($typed.Length, 2000))) } catch { $typed = '' }
        [Console]::Write([string][char]27 + ']133;C;' + $global:__halo.key + 'cmdline_url=' + $typed + [char]7)
      }
      $line
    }
  }
}
# Not for the programs this shell starts, also when none of the above ran.
$env:HALO_KEY = $null
