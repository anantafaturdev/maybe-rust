-- Lists the id, created_at and updated_at of every row the app started with, for clean_run_ids.py.
\pset format csv
\pset tuples_only on
select format($$select id, to_char(date_trunc('milliseconds', created_at), 'YYYY-MM-DD"T"HH24:MI:SS.MS'),
                       to_char(date_trunc('milliseconds', updated_at), 'YYYY-MM-DD"T"HH24:MI:SS.MS') from %I$$, table_name)
from information_schema.columns
where table_schema = 'public' and (column_name, data_type) in (('id', 'uuid'), ('created_at', 'timestamp without time zone'), ('updated_at', 'timestamp without time zone'))
group by table_name having count(*) = 3 order by table_name
\gexec
