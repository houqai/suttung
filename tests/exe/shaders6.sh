#!/bin/sh
# shaders6.sh <dxc.exe>: compiles shaders6.hlsl to tests/exe/dxil/, with dxc running in Suttung.
# https://github.com/microsoft/DirectXShaderCompiler/releases
set -e
dxc=$1
suttung=$(cd "$(dirname "$0")/../.." && pwd)/target/x86_64-apple-darwin/release/suttung
cd "$(dirname "$0")"
mkdir -p dxil
for model in 6_5 6_6; do
    [ $model = 6_5 ] && name=lib_rays || name=lib_rays_66
    SUTTUNG_HIDDEN=1 "$suttung" "$dxc" -nologo -HV 2018 -T "lib_$model" -Fo "dxil/$name.dxil" -Fc "${TMPDIR:-/tmp}/$name.txt" rays6.hlsl
done
# compile <entry> <model> <name of the files>
compile() {
    SUTTUNG_HIDDEN=1 "$suttung" "$dxc" -nologo -enable-16bit-types -HV 2018 -T "${1%%_*}_$2" -E "$1" \
        -Fo "dxil/$3.dxil" -Fc "${TMPDIR:-/tmp}/$3.txt" shaders6.hlsl
}
for entry in $(sed -nE 's/^[A-Za-z0-9]+ ([a-z]s_[a-z]+)\(.*/\1/p' shaders6.hlsl); do
    case $entry in
        cs_heap | cs_long*) ;; # need model 6.6
        as_* | ms_* | ps_mesh | cs_rays) compile "$entry" 6_5 "$entry" ;;
        *) compile "$entry" 6_2 "$entry" ;;
    esac
    # The newer way of naming resources.
    compile "$entry" 6_6 "${entry}_66"
done
