[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$dir = Join-Path $env:TEMP ('vb-cable-' + [guid]::NewGuid())
New-Item -ItemType Directory $dir | Out-Null
try {
    Invoke-WebRequest -UseBasicParsing -OutFile "$dir\pack.zip" 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip'
    Expand-Archive "$dir\pack.zip" "$dir\pack"
    $setup = "$dir\pack\VBCABLE_Setup_x64.exe"
    $signature = Get-AuthenticodeSignature $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'Burel|VB-Audio') {
        throw "wrong signature: $($signature.Status) $($signature.SignerCertificate.Subject)"
    }
    Start-Process $setup -ArgumentList '-i', '-h' -Verb RunAs -Wait
} catch {
    [Console]::Out.WriteLine($_.Exception.Message)
    exit 1
} finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
