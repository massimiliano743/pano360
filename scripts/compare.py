import sys
from PIL import Image
import numpy as np
a=np.asarray(Image.open(sys.argv[1]).convert('RGB')).astype(float)
b=np.asarray(Image.open(sys.argv[2]).convert('RGB')).astype(float)
if a.shape!=b.shape:
    print("shape",a.shape,b.shape); b=np.asarray(Image.open(sys.argv[2]).convert('RGB').resize((a.shape[1],a.shape[0]))).astype(float)
d=np.abs(a-b)
print("mean abs diff %.2f  | p95 %.1f | frac>40: %.3f"%(d.mean(), np.percentile(d,95), (d.max(axis=2)>40).mean()))
