// The audio of voice input (SPEC 0.318): what the worklet does to the microphone's samples
// before they go to the hub as PCM16 little-endian mono. Plain functions, so tests run them
// without an audio context.

/** A streaming resampler from `from` Hz to `to` Hz: each output sample is the mean of the input
 *  over the span it stands for (the input taken as steps), which also low-passes a downsampling.
 *  Input comes in chunks of any size; the output carries on across them. */
export class Resampler {
  private readonly span: number;
  private sum = 0;
  private filled = 0;

  constructor(from: number, to: number) {
    this.span = from / to;
  }

  /** The output samples this chunk completes. */
  push(input: ArrayLike<number>): number[] {
    const out: number[] = [];
    for (let i = 0; i < input.length; i++) {
      let left = 1;
      while (left > 1e-9) {
        const take = Math.min(left, this.span - this.filled);
        this.sum += input[i] * take;
        this.filled += take;
        left -= take;
        if (this.filled >= this.span - 1e-9) {
          out.push(this.sum / this.span);
          this.sum = 0;
          this.filled = 0;
        }
      }
    }
    return out;
  }
}

/** Float samples (-1..1, clamped) as PCM16 little-endian bytes. */
export function pcm16le(samples: ArrayLike<number>): ArrayBuffer {
  const buf = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buf);
  for (let i = 0; i < samples.length; i++) {
    const x = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(i * 2, Math.round(x < 0 ? x * 32768 : x * 32767), true);
  }
  return buf;
}

/** The length of the frames the hub gets, in seconds. */
export const FRAME_SECONDS = 0.1;
