# asio-sys 0.4 adds common, host and host/pc. Recent SDKs also include
# "host/pc/asiolist.h" and "common/iasiodrv.h" relative to the SDK root.
param([Parameter(Mandatory)][string]$SdkRoot)

$ErrorActionPreference = 'Stop'
foreach ($part in 'common/asio.h', 'host/asiodrivers.h', 'host/pc/asiolist.h', 'common/iasiodrv.h') {
    if (-not (Test-Path -LiteralPath (Join-Path $SdkRoot $part) -PathType Leaf)) {
        throw "The ASIO SDK is missing $part"
    }
}
# MSVC reads CL directly. Bindgen splits its arguments as shell words.
$clangRoot = $SdkRoot.Replace('\', '/')
"CPAL_ASIO_DIR=$SdkRoot" >> $env:GITHUB_ENV
"CL=$env:CL /I`"$SdkRoot`"" >> $env:GITHUB_ENV
"BINDGEN_EXTRA_CLANG_ARGS=$env:BINDGEN_EXTRA_CLANG_ARGS -I`"$clangRoot`"" >> $env:GITHUB_ENV
