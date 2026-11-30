#!/usr/bin/env bash
# Verifica la geometria delle proiezioni confrontando il render dello shader con il filtro v360 di FFmpeg.
# Richiede: ffmpeg, xvfb-run, python3 con Pillow e numpy, Mesa (render software). Solo Linux.
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${BIN:-target/release/pano360}
T=$(mktemp -d); export LIBGL_ALWAYS_SOFTWARE=1
python3 - "$T" <<'PY'
import sys, colorsys, numpy as np
from PIL import Image, ImageDraw
T=sys.argv[1]; W,H=3840,1920
hue=((np.arange(W)+0.5)/W)
img=np.zeros((H,W,3),np.float32)
for i in range(W): img[:,i,:]=colorsys.hsv_to_rgb(hue[i],0.85,1.0)
lat=90-((np.arange(H)+0.5)/H)*180
img=(img*(0.25+0.75*(lat+90)/180)[:,None,None]*255).astype(np.uint8)
im=Image.fromarray(img); d=ImageDraw.Draw(im)
for L in range(-180,181,15):
    X=(L+180)/360*W; d.line([(X,0),(X,H)],fill=(255,255,255) if L%90==0 else (0,0,0),width=3 if L%90==0 else 1)
for La in range(-75,90,15):
    Y=(90-La)/180*H; d.line([(0,Y),(W,Y)],fill=(255,255,255) if La==0 else (0,0,0),width=3 if La==0 else 1)
im.save(T+'/eq.png')
PY
ff() { ffmpeg -v error -y "$@"; }
ff -loop 1 -i "$T/eq.png" -t 1 -r 10 -pix_fmt yuv420p -c:v libx264 -crf 10 "$T/eq.mp4"
ff -i "$T/eq.mp4" -vf "v360=e:c3x2:w=2880:h=1920" -frames:v 10 -pix_fmt yuv420p -c:v libx264 -crf 10 "$T/cube.mp4"
ff -i "$T/eq.mp4" -vf "v360=e:eac:w=2880:h=1920"  -frames:v 10 -pix_fmt yuv420p -c:v libx264 -crf 10 "$T/eac.mp4"
ff -i "$T/eq.mp4" -vf "v360=e:hequirect:w=1920:h=1920" -frames:v 10 -pix_fmt yuv420p -c:v libx264 -crf 10 "$T/vr180.mp4"
for cfg in "0 0" "30 15" "-120 -35" "170 10" "20 75" "-60 -75" "180 0"; do set -- $cfg
  ff -i "$T/eq.mp4" -vf "v360=e:flat:h_fov=91.5:v_fov=60:w=960:h=540:yaw=$1:pitch=$2" -frames:v 1 "$T/ref.png"
  for k in "equirect eq" "cube cube" "eac eac"; do set -- $cfg $k
    xvfb-run -a -s "-screen 0 1280x720x24" "$BIN" "$T/$4.mp4" --hwdec no --pause --no-ui --size 960x540 --projection $3 --stereo mono --fov 60 --yaw $1 --pitch $2 --shot "$T/out.png" 2>/dev/null
    printf "yaw %5s pitch %4s  %-8s " $1 $2 $3; python3 scripts/compare.py "$T/out.png" "$T/ref.png"
  done
done
echo "Atteso: scarto medio ~4-12 (ricampionamento/compressione), uguale tra equirect/cube/eac. Valori >25 = geometria errata."
