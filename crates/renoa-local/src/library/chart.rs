//! Chart geometry, series cardinality, and OHLC bounds validation for Library blocks.

use std::collections::HashSet;

use super::{
    schema::{
        CandlePoint, ChartSeries, ChartType, LabeledValue, LibraryError, MAX_CHART_POINTS,
        MAX_CHART_SERIES,
    },
    validate::require_text,
};

pub(super) fn validate_chart(
    chart_type: ChartType,
    x: &mut [String],
    series: &mut [ChartSeries],
    items: &mut [LabeledValue],
    candles: &mut [CandlePoint],
) -> Result<(), LibraryError> {
    match chart_type {
        ChartType::Area | ChartType::Line => validate_series_chart(x, series, items, candles),
        ChartType::Bar => validate_bar_chart(x, series, items, candles),
        ChartType::Pie => validate_pie_chart(x, series, items, candles),
        ChartType::Candlestick => validate_candlestick_chart(x, series, items, candles),
    }
}

fn validate_series_chart(
    x: &mut [String],
    series: &mut [ChartSeries],
    items: &[LabeledValue],
    candles: &[CandlePoint],
) -> Result<(), LibraryError> {
    if !items.is_empty() || !candles.is_empty() {
        return Err(LibraryError::Invalid(
            "area/line charts accept only x and series".to_owned(),
        ));
    }
    if x.len() < 2 || x.len() > MAX_CHART_POINTS {
        return Err(LibraryError::Invalid(format!(
            "series chart requires 2 to {MAX_CHART_POINTS} x labels"
        )));
    }
    for label in x.iter_mut() {
        *label = require_text(label, 80, "chart x label")?;
    }
    if series.is_empty() || series.len() > MAX_CHART_SERIES {
        return Err(LibraryError::Invalid(format!(
            "series chart requires 1 to {MAX_CHART_SERIES} series"
        )));
    }
    for s in series.iter_mut() {
        s.name = require_text(&s.name, 80, "chart series name")?;
        if s.values.len() != x.len() || !s.values.iter().all(|v| v.is_finite()) {
            return Err(LibraryError::Invalid(
                "each chart series must have finite values matching x".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_bar_chart(
    x: &mut [String],
    series: &mut [ChartSeries],
    items: &mut [LabeledValue],
    candles: &[CandlePoint],
) -> Result<(), LibraryError> {
    if !candles.is_empty() {
        return Err(LibraryError::Invalid(
            "bar chart does not accept candles".to_owned(),
        ));
    }
    if !items.is_empty() {
        if !x.is_empty() || !series.is_empty() {
            return Err(LibraryError::Invalid(
                "bar chart takes either items or x/series, not both".to_owned(),
            ));
        }
        if items.len() > MAX_CHART_POINTS {
            return Err(LibraryError::Invalid("too many bar items".to_owned()));
        }
        let mut seen = HashSet::with_capacity(items.len());
        for item in items.iter_mut() {
            item.label = require_text(&item.label, 80, "bar label")?;
            if !item.value.is_finite() || !seen.insert(item.label.clone()) {
                return Err(LibraryError::Invalid(
                    "bar items require unique labels and finite values".to_owned(),
                ));
            }
        }
        return Ok(());
    }
    if series.len() == 1 && !x.is_empty() && x.len() <= MAX_CHART_POINTS {
        let mut seen = HashSet::with_capacity(x.len());
        for label in x.iter_mut() {
            *label = require_text(label, 80, "bar x label")?;
            if !seen.insert(label.clone()) {
                return Err(LibraryError::Invalid(
                    "bar chart x labels must be unique".to_owned(),
                ));
            }
        }
        series[0].name = require_text(&series[0].name, 80, "bar series name")?;
        if series[0].values.len() != x.len() || !series[0].values.iter().all(|v| v.is_finite()) {
            return Err(LibraryError::Invalid(
                "bar chart values must be finite and match x".to_owned(),
            ));
        }
        return Ok(());
    }
    Err(LibraryError::Invalid(
        "bar chart requires non-empty items or a single x/series pair".to_owned(),
    ))
}

fn validate_pie_chart(
    x: &[String],
    series: &[ChartSeries],
    items: &mut [LabeledValue],
    candles: &[CandlePoint],
) -> Result<(), LibraryError> {
    if !x.is_empty() || !series.is_empty() || !candles.is_empty() {
        return Err(LibraryError::Invalid(
            "pie chart accepts only items".to_owned(),
        ));
    }
    if items.is_empty() || items.len() > MAX_CHART_POINTS {
        return Err(LibraryError::Invalid(
            "pie chart requires non-empty items".to_owned(),
        ));
    }
    let mut seen = HashSet::with_capacity(items.len());
    for item in items.iter_mut() {
        item.label = require_text(&item.label, 80, "pie label")?;
        if !item.value.is_finite() || item.value <= 0.0 || !seen.insert(item.label.clone()) {
            return Err(LibraryError::Invalid(
                "pie items require unique labels and positive finite values".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_candlestick_chart(
    x: &[String],
    series: &[ChartSeries],
    items: &[LabeledValue],
    candles: &mut [CandlePoint],
) -> Result<(), LibraryError> {
    if !x.is_empty() || !series.is_empty() || !items.is_empty() {
        return Err(LibraryError::Invalid(
            "candlestick chart accepts only candles".to_owned(),
        ));
    }
    if candles.is_empty() || candles.len() > MAX_CHART_POINTS {
        return Err(LibraryError::Invalid(
            "candlestick chart requires non-empty candles".to_owned(),
        ));
    }
    let mut seen = HashSet::with_capacity(candles.len());
    for c in candles.iter_mut() {
        c.label = require_text(&c.label, 80, "candle label")?;
        if !seen.insert(c.label.clone())
            || !c.open.is_finite()
            || !c.high.is_finite()
            || !c.low.is_finite()
            || !c.close.is_finite()
            || c.low > c.open.min(c.close)
            || c.high < c.open.max(c.close)
        {
            return Err(LibraryError::Invalid(
                "candles require unique labels and valid finite OHLC bounds".to_owned(),
            ));
        }
    }
    Ok(())
}
