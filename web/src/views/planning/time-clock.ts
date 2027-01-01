export type Timer = { key: string; startedAt: string; runningSince: number | null; elapsed: number };

export function readTimer(value: string | null): Timer | null {
  if (!value) return null;
  try {
    const timer = JSON.parse(value);
    return typeof timer?.key === 'string' && timer.key && typeof timer.startedAt === 'string' &&
      Number.isFinite(Date.parse(timer.startedAt)) && Number.isFinite(timer.elapsed) && timer.elapsed >= 0 &&
      (timer.runningSince === null || Number.isFinite(timer.runningSince)) ? timer : null;
  } catch {
    return null;
  }
}

export function startTimer(key: string, now: number): Timer {
  return { key, startedAt: new Date(now).toISOString(), runningSince: now, elapsed: 0 };
}

export function elapsedMs(timer: Timer, now: number) {
  return timer.elapsed + (timer.runningSince === null ? 0 : Math.max(0, now - timer.runningSince));
}

export function pauseTimer(timer: Timer, now: number): Timer {
  return { ...timer, elapsed: elapsedMs(timer, now), runningSince: null };
}

export function resumeTimer(timer: Timer, now: number): Timer {
  return timer.runningSince === null ? { ...timer, runningSince: now } : timer;
}

export function clockText(milliseconds: number) {
  const seconds = Math.floor(milliseconds / 1000);
  return [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((n) => String(n).padStart(2, '0')).join(':');
}
