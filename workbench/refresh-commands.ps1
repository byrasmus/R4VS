# Developer-only refresh. Extract compatibility identifiers and key combinations only.
$ErrorActionPreference = 'Stop'
$url = 'https://raw.githubusercontent.com/rstudio/rstudio/v2026.11.1%2B204/src/gwt/src/org/rstudio/studio/client/workbench/commands/Commands.cmd.xml'
$bytes = (Invoke-WebRequest -Uri $url).RawContentStream.ToArray()
if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)) -ne
    'A08E345F1B230896930DA7FEF6094004F258024FE2EAB5BA5819A2FB86A35052') {
    throw 'Unexpected RStudio source. Review the tag and platform rules before refreshing.'
}
[xml]$doc = [Text.Encoding]::UTF8.GetString($bytes)
$ids = [string[]]$doc.SelectNodes('//cmd[@id]').id
[Array]::Sort($ids, [StringComparer]::Ordinal)
$bindings = $doc.SelectNodes('//shortcut[@refid]') | Where-Object {
    'default' -notin ($_.disableModes -split ',')
} | Group-Object -Property refid -AsHashTable -CaseSensitive

function Get-PlatformBindings($id, $mac) {
    $primary = if ($mac) { 'Meta+' } else { 'Ctrl+' }
    $keys = foreach ($binding in $bindings[$id]) {
        $condition = $binding.GetAttribute('if')
        if ($condition -eq 'org.rstudio.core.client.BrowseCap.isMacintosh()') {
            if (!$mac) { continue }
        } elseif ($condition -eq '!org.rstudio.core.client.BrowseCap.isMacintosh()') {
            if ($mac) { continue }
        } elseif ($condition) { return '?' }
        if ($binding.value -match '\s') { return '?' }
        # Posit's reference specifies one primary modifier for the two pipe declarations.
        if ($id -eq 'insertPipeOperator' -and !$binding.value.StartsWith($primary)) { continue }
        $binding.value -split '\|' -creplace 'Cmd\+', $primary
    }
    if (!$keys) { return '-' }
    return ($keys | Select-Object -Unique) -join '|'
}

$rows = foreach ($id in $ids) {
    if (!$bindings.ContainsKey($id)) { $id; continue }
    "$id $(Get-PlatformBindings $id $false) $(Get-PlatformBindings $id $true)"
}
$rows | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'src/rstudio.txt') -Encoding utf8
