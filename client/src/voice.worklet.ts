// The audio worklet of voice input (SPEC 0.318), a file of its own: the page's CSP allows
// workers and worklets only as same-origin files. It resamples the microphone from the context's
// rate to the hub's, and posts ~100 ms of PCM16 little-endian at a time (an ArrayBuffer). On
// `flush` it posts what is left, then the string `flushed`.

import { FRAME_SECONDS, Resampler, pcm16le } from './voice-dsp';

// The worklet scope's globals, which lib.dom does not declare.
declare const sampleRate: number;
declare class AudioWorkletProcessor {
  readonly port: MessagePort;
  constructor(options?: unknown);
}
declare function registerProcessor(name: string, ctor: new (options: { processorOptions: { rate: number } }) => AudioWorkletProcessor): void;

class VoiceCapture extends AudioWorkletProcessor {
  private readonly resampler: Resampler;
  private readonly size: number;
  private pending: number[] = [];

  constructor(options: { processorOptions: { rate: number } }) {
    super();
    const rate = options.processorOptions.rate;
    this.resampler = new Resampler(sampleRate, rate);
    this.size = Math.round(rate * FRAME_SECONDS);
    this.port.onmessage = () => {
      if (this.pending.length > 0) this.post(this.pending.length);
      this.port.postMessage('flushed');
    };
  }

  private post(n: number): void {
    const buf = pcm16le(this.pending.splice(0, n));
    this.port.postMessage(buf, [buf]);
  }

  process(inputs: Float32Array[][]): boolean {
    const mono = inputs[0]?.[0];
    if (mono) {
      for (const x of this.resampler.push(mono)) this.pending.push(x);
      while (this.pending.length >= this.size) this.post(this.size);
    }
    return true;
  }
}

registerProcessor('voice-capture', VoiceCapture);
