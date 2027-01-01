/** React runs the returned cleanup before another seek or when the player goes away. */
export function seekWhenReady(video: HTMLVideoElement, offset: number): () => void {
  video.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  const apply = () => {
    video.currentTime = offset;
  };

  if (video.readyState >= 1) {
    apply();
  } else {
    video.addEventListener('loadedmetadata', apply, { once: true });
  }

  return () => video.removeEventListener('loadedmetadata', apply);
}
