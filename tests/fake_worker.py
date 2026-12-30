"""Protocol fixture, not an OCR backend exposed to users."""
import json
import os
from pathlib import Path
import sys
import time
count = 0
model = "mock"
inference = {}
sys.stdin.reconfigure(encoding="utf-8")
for line in sys.stdin:
    req = json.loads(line)
    op = req['op']
    if op == 'shutdown':
        break
    if op == 'init':
        model = req.get('model', 'mock')
        inference = {k:req.get(k) for k in ('max_pixels', 'detect', 'outlined_only')}
    result = {'model':model, 'pid':os.getpid(),
              'inference':inference, 'revision':'v1', 'device':'cpu',
              'capabilities':{'input':'cropped_text_image','gpu':False,'confidence':False,
                              'max_concurrency':1,'together':3 if model == 'mock-together' else 1,'internal_grayscale':False,'multiline_reliable':False}}
    if op == 'ocr':
        name = Path(req['images'][0]).stem
        if name == 'exit':
            os._exit(7)
        if name == 'cancel':
            time.sleep(30)
        if name == 'slow':
            time.sleep(0.6)
        if name == 'error':
            print(json.dumps({'id':req['id'],'ok':False,'error':'controlled model failure'}),flush=True)
            continue
        if name == 'bad_id':
            req['id'] += 1
        texts = []
        for _ in req['images']:
            count += 1
            # Only Japanese is translated.
            texts.append(f'字幕{count}' if model == 'mock-japanese' else str(count))
        if name == 'short':
            texts.pop()
        result.update(texts=texts,elapsed_ms=1,confidence=None)
    print(json.dumps({'id':req['id'],'ok':True,'result':result}),flush=True)
