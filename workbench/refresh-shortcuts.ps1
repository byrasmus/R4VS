# Developer-only refresh. Keep only the command IDs implemented by the workbench.
param([string[]]$Add = @())
$ErrorActionPreference = 'Stop'
$file = Join-Path $PSScriptRoot 'src/shortcuts.txt'
$ids = @($Add)
if (Test-Path $file) {
    $ids += Get-Content $file | ForEach-Object { ($_ -split ' ')[0] }
}
$url = 'https://raw.githubusercontent.com/rstudio/rstudio/v2026.11.1%2B204/src/gwt/src/org/rstudio/studio/client/workbench/commands/Commands.cmd.xml'
$bytes = (Invoke-WebRequest -Uri $url).RawContentStream.ToArray()
if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)) -ne
    'A08E345F1B230896930DA7FEF6094004F258024FE2EAB5BA5819A2FB86A35052') {
    throw 'Unexpected RStudio source. Review the tag and platform rules before refreshing.'
}
[xml]$doc = [Text.Encoding]::UTF8.GetString($bytes)
$shortcuts = $doc.SelectNodes('//shortcut[@refid]') | Where-Object {
    'default' -notin ($_.disableModes -split ',')
}
$rows = foreach ($id in ($ids | Sort-Object -Unique -Culture en-US)) {
    $matchesForId = @($shortcuts | Where-Object { $_.refid -ceq $id })
    if (!$matchesForId -or ($matchesForId | Where-Object { $_.if })) {
        throw "Review missing or conditional shortcut for $id"
    }
    # Posit's reference specifies one primary modifier per platform for Insert Pipe.
    $values = if ($id -eq 'insertPipeOperator') {
        $matchesForId.value -replace '^(Ctrl|Meta)\+', 'Cmd+' | Select-Object -Unique
    } else { $matchesForId.value }
    if (@($values).Count -ne 1 -or $values -match '\s') { throw "Review alternatives for $id" }
    "$id $($values -replace '^Cmd\+', 'Ctrl+') $($values -replace '^Cmd\+', 'Meta+')"
}
$rows | Set-Content -LiteralPath $file -Encoding utf8
