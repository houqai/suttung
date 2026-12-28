#!/bin/sh
# shaders6.sh <dxc.exe>: compiles shaders6.hlsl to tests/exe/dxil/, with dxc running in Suttung.
# https://github.com/microsoft/DirectXShaderCompiler/releases
set -e
dxc=$1
suttung=$(cd "$(dirname "$0")/../.." && pwd)/target/x86_64-apple-darwin/release/suttung
cd "$(dirname "$0")"
mkdir -p dxil
for entry in $(sed -nE 's/^[A-Za-z0-9]+ ([vpchd]s_[a-z]+)\(.*/\1/p' shaders6.hlsl); do
    stage=${entry%%_*}
    [ "$entry" = cs_heap ] ||
    SUTTUNG_HIDDEN=1 "$suttung" "$dxc" -nologo -enable-16bit-types -HV 2018 -T "${stage}_6_2" -E "$entry" -Fo "dxil/$entry.dxil" -Fc "${TMPDIR:-/tmp}/$entry.txt" shaders6.hlsl
    # The newer way of naming resources.
    SUTTUNG_HIDDEN=1 "$suttung" "$dxc" -nologo -enable-16bit-types -HV 2018 -T "${stage}_6_6" -E "$entry" -Fo "dxil/${entry}_66.dxil" -Fc "${TMPDIR:-/tmp}/${entry}_66.txt" shaders6.hlsl
done
