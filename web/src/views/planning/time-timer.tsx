import { useEffect, useState } from 'react';
import { AskButton, Button, ErrorNote } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';
import { useSession } from '../../session.tsx';
import { clockText, elapsedMs, pauseTimer, readTimer, resumeTimer, startTimer, type Timer } from './time-clock.ts';

// Only the active issue key and clock are stored. Notes and other issue data stay on the server.
export function useTimer() {
  const { boot, user } = useSession();
  const storage = 'time:' + boot.org?.id + ':' + user.id;
  const [unavailable, setUnavailable] = useState(false);
  const [timer, setTimer] = useState<Timer | null>(null);
  useEffect(() => {
    const refresh = () => {
      try {
        setTimer(readTimer(window.localStorage.getItem(storage)));
      } catch {
        setUnavailable(true);
      }
    };
    refresh();
    window.addEventListener('storage', refresh);
    window.addEventListener('work-timer-changed', refresh);
    return () => {
      window.removeEventListener('storage', refresh);
      window.removeEventListener('work-timer-changed', refresh);
    };
  }, [storage]);

  function change(next: Timer | null) {
    try {
      const current = readTimer(window.localStorage.getItem(storage));
      if (JSON.stringify(timer) !== JSON.stringify(current)) {
        setTimer(current);
        return false;
      }
      if (next) window.localStorage.setItem(storage, JSON.stringify(next));
      else window.localStorage.removeItem(storage);
      setTimer(next);
      window.dispatchEvent(new Event('work-timer-changed'));
      return true;
    } catch {
      setUnavailable(true);
      return false;
    }
  }
  return { timer, change, unavailable };
}

export function TimerBar({ clock, issueKey, onUse }: {
  clock: ReturnType<typeof useTimer>;
  issueKey?: string;
  onUse: (timer: Timer) => void;
}) {
  const { timer, change, unavailable } = clock;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!timer || timer.runningSince === null) return;
    const interval = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(interval);
  }, [timer]);
  if (unavailable) return <ErrorNote message={t('Allow browser storage to use the timer.')} />;
  if (!timer) return issueKey && /^.+-\d+$/.test(issueKey) ? <Button icon="clock" onClick={() => change(startTimer(issueKey, Date.now()))}>{t('Start timer')}</Button> : null;
  const same = !issueKey || timer.key === issueKey;
  return <div className="time-actions">
    <strong>{timer.key}</strong>
    <span role="timer">{clockText(elapsedMs(timer, now))}</span>
    {timer.runningSince === null
      ? <Button onClick={() => change(resumeTimer(timer, Date.now()))}>{t('Resume timer')}</Button>
      : <Button onClick={() => change(pauseTimer(timer, Date.now()))}>{t('Pause timer')}</Button>}
    {same && <Button onClick={() => {
      const paused = pauseTimer(timer, Date.now());
      if (change(paused)) onUse(paused);
    }}>{t('Use tracked time')}</Button>}
    <AskButton variant="ghost" question={{ title: t('Discard tracked time?'), body: timer.key, confirm: t('Discard') }}
      onConfirm={() => { change(null); }}>{t('Discard')}</AskButton>
  </div>;
}
