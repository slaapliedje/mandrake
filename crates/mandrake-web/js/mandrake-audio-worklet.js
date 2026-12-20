// AudioWorkletProcessor for mandrake-web. Plays interleaved stereo f32 blocks that
// the main thread renders with the WASM mixer (`mix_audio`) and posts here. It
// generates no audio itself: with an empty ring it outputs silence.
class M2MixerOutput extends AudioWorkletProcessor {
  constructor() {
    super();
    this.blocks = [];
    this.head = 0;
    this.offset = 0;
    this.port.onmessage = (ev) => {
      const block = ev.data;
      if (block && block.length >= 2) this.blocks.push(block);
    };
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    const left = out[0];
    const right = out[1] || out[0];
    const frames = left.length;
    let i = 0;
    while (i < frames) {
      if (this.head >= this.blocks.length) {
        left.fill(0, i);
        if (right !== left) right.fill(0, i);
        break;
      }
      const block = this.blocks[this.head];
      const blockFrames = block.length >>> 1;
      const take = Math.min(frames - i, blockFrames - this.offset);
      let src = this.offset * 2;
      for (let n = 0; n < take; n++) {
        left[i] = block[src];
        right[i] = block[src + 1];
        i++;
        src += 2;
      }
      this.offset += take;
      if (this.offset >= blockFrames) {
        this.blocks[this.head] = null;
        this.head++;
        this.offset = 0;
        this.port.postMessage(block, [block.buffer]);
      }
    }
    if (this.head > 0) {
      if (this.head >= this.blocks.length) {
        this.blocks.length = 0;
        this.head = 0;
      } else if (this.head >= 8 && this.head * 2 >= this.blocks.length) {
        this.blocks = this.blocks.slice(this.head);
        this.head = 0;
      }
    }
    return true;
  }
}

registerProcessor("m2-mixer-output", M2MixerOutput);
