import type {Live} from './api';
import {formatDate, t} from './i18n';

export function Events({live}: {live: Live}) {
  return (
    <section>
      <h1>{t('Events')}</h1>
      <p class="muted">{t('The latest {count} events since this page opened.', {count: live.events.length})}</p>
      <table class="list"><tbody>
        {live.events.map((e, i) => {
          const {event, ...rest} = e.event;
          return <tr key={i}><td class="small muted">{formatDate(e.at, 'time')}</td><td>{event}</td><td class="mono small">{JSON.stringify(rest)}</td></tr>;
        })}
      </tbody></table>
    </section>
  );
}
