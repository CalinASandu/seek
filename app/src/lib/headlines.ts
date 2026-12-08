// The Overview's one sentence. Cheeky only when the numbers are: every figure in it comes from the input, a quiet
// month gets a quiet line, and the same line never shows twice in a row.
import { formatSize } from "./format";

export interface HeadlineInput {
  /** Short drive name, e.g. "C:" or "Backup 2TB". */
  drive: string;
  /** Days of measured history for this drive. */
  days: number;
  /** Used-space change over the last 30 days (or the days measured, if fewer). */
  delta: number;
  usedPct: number;
  /** When the drive is full at this pace, if it fits well. */
  fullBy: number | null;
  /** Bytes the Decimator moved to the Recycle Bin in the last 30 days. */
  freed: number;
  /** The folder that grew most, by its last name, with how much. */
  topFolder: { name: string; delta: number } | null;
  now: number;
}

export interface Headline {
  key: string;
  text: string;
}

const GB = 1024 ** 3;

type Situation = "new" | "freed" | "full" | "filling" | "ate" | "lighter" | "quiet";

/** The situation a drive is in, most newsworthy first; `null` when nothing stands out. */
export function situation(i: HeadlineInput): Situation {
  if (i.days < 3) return "new";
  if (i.freed >= 10 * GB) return "freed";
  if (i.usedPct >= 90) return "full";
  if (i.fullBy !== null && i.fullBy - i.now < 120 * 86_400_000) return "filling";
  if (i.delta >= 20 * GB) return "ate";
  if (i.delta <= -10 * GB) return "lighter";
  return "quiet";
}

const RANK: Record<Situation, number> = { full: 6, filling: 5, freed: 4, ate: 3, lighter: 2, quiet: 1, new: 0 };

/** How much a drive's story is worth telling: the Overview leads with the drive that scores highest. */
export function storyScore(i: HeadlineInput): number {
  return RANK[situation(i)] * 1e15 + Math.abs(i.delta);
}

function month(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { month: "long", year: new Date(ms).getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
}

const LINES: Record<Situation, ((i: HeadlineInput, s: (n: number) => string) => string)[]> = {
  new: [
    (i) => `Seek started keeping an eye on ${i.drive}. The story starts here.`,
    (i) => `${i.drive} is new here. Give it a few days and it will have something to say.`,
    (i) => `Watching ${i.drive} from today on. No judgement. Yet.`,
  ],
  freed: [
    (i, s) => `You freed ${s(i.freed)} this month. Look at you.`,
    (i, s) => `${s(i.freed)} gone to the bin this month. Your drives say thanks.`,
    (i, s) => `${s(i.freed)} lighter, thanks to you. Nicely done.`,
  ],
  full: [
    (i) => `${i.drive} is ${Math.round(i.usedPct)}% full. It's running out of room to breathe.`,
    (i) => `${i.drive} is at ${Math.round(i.usedPct)}%. Something has to go.`,
    (i) => `${Math.round(i.usedPct)}% full. ${i.drive} would like a word.`,
  ],
  filling: [
    (i) => `At this rate, ${i.drive} is full by ${month(i.fullBy!)}.`,
    (i) => `${i.drive} fills up around ${month(i.fullBy!)} if nothing changes.`,
    (i) => `${month(i.fullBy!)}: that's when ${i.drive} runs out, at this pace.`,
  ],
  ate: [
    (i, s) => `${i.drive} ate another ${s(i.delta)} this month. Your SSD has feelings too.`,
    (i, s) => `Another ${s(i.delta)} on ${i.drive} this month. It adds up.`,
    (i, s) => `${i.drive} is ${s(i.delta)} heavier than a month ago. Something's been snacking.`,
  ],
  lighter: [
    (i, s) => `${i.drive} is ${s(-i.delta)} lighter than a month ago.`,
    (i, s) => `${s(-i.delta)} off ${i.drive} this month. Breathing room.`,
    (i, s) => `${i.drive} lost ${s(-i.delta)} this month. The good kind of loss.`,
  ],
  quiet: [
    (i) => `Quiet month. ${i.drive} barely moved.`,
    (i) => `Nothing dramatic on ${i.drive}. Steady as it goes.`,
    (i) => `${i.drive} is holding steady. Enjoy it while it lasts.`,
  ],
};

/** One headline for `input`; never the line `lastKey` names. The choice is stable within a day. */
export function pickHeadline(input: HeadlineInput, lastKey?: string | null): Headline {
  const sit = situation(input);
  const lines = LINES[sit];
  const day = Math.floor(input.now / 86_400_000);
  let n = day % lines.length;
  if (`${sit}:${n}` === lastKey) n = (n + 1) % lines.length;
  let text = (lines[n] ?? lines[0]!)(input, formatSize);
  if (sit === "ate" && input.topFolder && input.topFolder.delta >= input.delta / 3) {
    text += ` Most of it went to ${input.topFolder.name}.`;
  }
  return { key: `${sit}:${n}`, text };
}
