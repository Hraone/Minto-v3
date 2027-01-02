use crate::{accounts::rupees, escape};
use sqlx::{PgPool, Row};

const RANGES: [(&str, &str); 4] = [("day", "Day"), ("week", "Week"), ("month", "Month"), ("year", "Year")];

const PERIOD: &str = "WITH d AS (SELECT (now() AT TIME ZONE 'Asia/Kolkata')::date AS today),
 p AS (SELECT date_trunc($2, today::timestamp)::date AS first, (date_trunc($2, today::timestamp) + ('1 ' || $2)::interval - interval '1 day')::date AS last FROM d),
 t AS (SELECT x.* FROM minto_transactions x, p WHERE x.user_id = $1 AND x.spent_on BETWEEN p.first AND p.last)";

pub async fn render(db: &PgPool, uid: &str, range: Option<&str>) -> Result<String, sqlx::Error> {
    let range = RANGES.iter().map(|r| r.0).find(|r| Some(*r) == range).unwrap_or("month");
    let tabs: String = RANGES
        .iter()
        .map(|(v, l)| format!("<a href=\"/home?range={v}\"{}>{l}</a>", if *v == range { " aria-current=page" } else { "" }))
        .collect();

    let totals = sqlx::query(&format!(
        "{PERIOD} SELECT
           COALESCE(sum(amount) FILTER (WHERE kind = 'income'), 0.00)::text AS income,
           COALESCE(sum(amount) FILTER (WHERE kind = 'expense' AND direction = 'out'), 0.00)::text AS expense,
           (COALESCE(sum(amount) FILTER (WHERE kind = 'income'), 0.00) - COALESCE(sum(amount) FILTER (WHERE kind = 'expense' AND direction = 'out'), 0.00))::text AS net,
           COALESCE(sum(amount) FILTER (WHERE kind = 'investment' AND direction = 'out'), 0.00)::text AS invested,
           (SELECT COALESCE(sum(balance), 0.00)::text FROM minto_accounts WHERE user_id = $1 AND kind <> 'credit_card') AS money,
           (SELECT COALESCE(sum(balance), 0.00)::text FROM minto_accounts WHERE user_id = $1 AND kind = 'credit_card') AS due
         FROM t"
    ))
    .bind(uid)
    .bind(range)
    .fetch_one(db)
    .await?;
    let stats: String = [("Income", "income"), ("Expenses", "expense"), ("Net", "net"), ("Invested", "invested"), ("Bank and cash", "money"), ("Card due", "due")]
        .iter()
        .map(|(label, key)| format!("<div><small>{label}</small><b>{}</b></div>", rupees(&totals.get::<String, _>(*key))))
        .collect();

    let mut charts = String::new();
    if range != "day" {
        let step = if range == "year" { "month" } else { "day" };
        let bars = sqlx::query(&format!(
            "{PERIOD}, b AS (SELECT g::date AS at FROM p, generate_series(p.first::timestamp, p.last::timestamp, ('1 ' || $3)::interval) g),
             s AS (SELECT b.at,
               COALESCE(sum(t.amount) FILTER (WHERE t.kind = 'income'), 0) AS i,
               COALESCE(sum(t.amount) FILTER (WHERE t.kind = 'expense' AND t.direction = 'out'), 0) AS e
               FROM b LEFT JOIN t ON date_trunc($3, t.spent_on::timestamp)::date = b.at GROUP BY b.at)
             SELECT to_char(at, CASE $2 WHEN 'year' THEN 'Mon' WHEN 'week' THEN 'Dy' ELSE 'FMDD' END) AS label,
               to_char(at, 'DD Mon') AS name, i::text AS income, e::text AS expense,
               COALESCE(i * 100 / NULLIF(max(GREATEST(i, e)) OVER (), 0), 0)::int AS ih,
               COALESCE(e * 100 / NULLIF(max(GREATEST(i, e)) OVER (), 0), 0)::int AS eh
             FROM s ORDER BY at"
        ))
        .bind(uid)
        .bind(range)
        .bind(step)
        .fetch_all(db)
        .await?;
        let columns: String = bars
            .iter()
            .enumerate()
            .map(|(n, r)| {
                let label = if range != "month" || n % 5 == 0 { r.get::<String, _>("label") } else { String::new() };
                format!(
                    "<div title=\"{}: income {}, expenses {}\"><span><i style=\"height:{}%\"></i><u style=\"height:{}%\"></u></span><small>{label}</small></div>",
                    r.get::<String, _>("name"),
                    rupees(&r.get::<String, _>("income")),
                    rupees(&r.get::<String, _>("expense")),
                    r.get::<i32, _>("ih"),
                    r.get::<i32, _>("eh"),
                )
            })
            .collect();
        charts = format!("<section><h2>Income and expenses</h2><div class=bars>{columns}</div><p class=key><i></i>Income <u></u>Expenses</p></section>");
    }

    let categories = sqlx::query(&format!(
        "{PERIOD} SELECT COALESCE(category, 'other') AS category, sum(amount)::text AS total,
           (sum(amount) * 100 / max(sum(amount)) OVER ())::int AS width
         FROM t WHERE kind = 'expense' AND direction = 'out' GROUP BY 1 ORDER BY sum(amount) DESC"
    ))
    .bind(uid)
    .bind(range)
    .fetch_all(db)
    .await?;
    let rows: String = categories
        .iter()
        .map(|r| {
            format!(
                "<div class=cat><span>{}</span><span>{}</span><i style=\"width:{}%\"></i></div>",
                escape(&r.get::<String, _>("category")),
                rupees(&r.get::<String, _>("total")),
                r.get::<i32, _>("width"),
            )
        })
        .collect();
    let rows = if rows.is_empty() { "<p>No expenses in this period.</p>".to_string() } else { rows };

    Ok(format!("<div class=tabs>{tabs}</div><div class=stats>{stats}</div><div class=charts>{charts}<section><h2>Spending by category</h2>{rows}</section></div>"))
}
