import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

import { besideAnchor, whileMoving } from './place.ts';
import { useEscape } from './use-escape.ts';

type PopoverProps = {
  anchor: HTMLElement | null;
  onClose: () => void;
  children: ReactNode;
  align?: 'start' | 'end';
  width?: number;
  /** A class of its own beside `popover`, for a panel that lays out its content itself. */
  className?: string;
};

/** A panel attached to an element; closes on a click elsewhere or Escape, and stays at it while the page moves. */
export function Popover({ anchor, onClose, children, align = 'start', width, className }: PopoverProps) {
  const panel = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState<{ top: number; left: number } | null>(null);
  useEscape(onClose);

  useLayoutEffect(() => {
    const own = panel.current;

    if (!anchor || !own) {
      return undefined;
    }

    const place = () => {
      const next = besideAnchor(anchor.getBoundingClientRect(), own.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight }, align);
      setPosition((current) => (current?.top === next.top && current.left === next.left ? current : next));
    };

    place();

    return whileMoving(own, place);
  }, [anchor, align, children]);

  useEffect(() => {
    const handle = (event: MouseEvent) => {
      const target = event.target as Node;

      if (!panel.current?.contains(target) && !anchor?.contains(target)) {
        onClose();
      }
    };

    document.addEventListener('mousedown', handle);

    return () => document.removeEventListener('mousedown', handle);
  }, [anchor, onClose]);

  return createPortal(
    <div ref={panel} className={className ? `popover ${className}` : 'popover'} style={{ top: position?.top ?? -9999, left: position?.left ?? -9999, width, visibility: position ? 'visible' : 'hidden' }}>
      {children}
    </div>,
    document.body,
  );
}
