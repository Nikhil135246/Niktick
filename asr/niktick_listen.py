"""Niktick voice sidecar: listen on the default mic, transcribe with Whisper base, print each phrase.
Prints '##READY' once the model is loaded, '##ERR:<msg>' on failure, then one line per recognized phrase.
The app kills this process to stop listening."""
import os, sys, numpy as np, sounddevice as sd
from faster_whisper import WhisperModel

ROOT = os.path.expanduser(r"~\.niktick-asr")
SR = 16000
BLOCK = int(0.5 * SR)   # read in 0.5s chunks
THRESH = 0.01           # RMS above this counts as speech (tune per mic)
END_SILENCE = 0.5       # seconds of silence that ends a phrase
MIN_SPEECH = 0.3        # ignore blips shorter than this
MAX_SPEECH = 20.0       # force-flush a very long phrase

try:
    model = WhisperModel("base", device="cpu", compute_type="int8", download_root=os.path.join(ROOT, "models"))
except Exception as e:
    print("##ERR:" + str(e), flush=True)
    sys.exit(1)
print("##READY", flush=True)

buf, spoke, silence = [], 0.0, 0.0
try:
    with sd.InputStream(samplerate=SR, channels=1, dtype="float32", blocksize=BLOCK) as stream:
        while True:
            data, _ = stream.read(BLOCK)
            mono = data[:, 0]
            rms = float(np.sqrt(np.mean(mono ** 2)))
            if rms > THRESH:
                buf.append(mono); spoke += 0.5; silence = 0.0
            elif buf:
                buf.append(mono); silence += 0.5
            if buf and (silence >= END_SILENCE or spoke >= MAX_SPEECH):
                audio, said = np.concatenate(buf), spoke
                buf, spoke, silence = [], 0.0, 0.0
                if said >= MIN_SPEECH:
                    segs, info = model.transcribe(audio, beam_size=1)
                    if info.language not in ("en", "hi"):  # user speaks only English/Hindi; avoid stray languages
                        segs, _ = model.transcribe(audio, beam_size=1, language="en")
                    text = " ".join(s.text for s in segs).strip()
                    if text:
                        print(text, flush=True)
except Exception as e:
    print("##ERR:" + str(e), flush=True)
