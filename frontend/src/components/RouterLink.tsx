import type { ComponentProps } from 'react';
import { Link } from 'react-router-dom';

/** Astryx's link `as`: an in-app `href` navigates without reloading the page. */
export function RouterLink({ href, ...props }: ComponentProps<'a'>) {
  return <Link to={href ?? ''} {...props} />;
}
