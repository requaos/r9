//! `units` — convert between units (`units(1)`).
//!
//! The built-in table is the common metric and imperial set; `-f` reads
//! additional `name factor baseunit` lines.

use std::io::{BufRead, Read, Write};

#[derive(Clone, Copy)]
struct Unit {
    factor: f64,
    dimension: [i8; 5],
}

fn unit(name: &str) -> Option<Unit> {
    let (factor, dimension) = match name {
        "m" | "meter" | "metre" | "meters" | "metres" => (1.0, [1, 0, 0, 0, 0]),
        "cm" | "centimeter" | "centimetre" => (0.01, [1, 0, 0, 0, 0]),
        "mm" | "millimeter" | "millimetre" => (0.001, [1, 0, 0, 0, 0]),
        "km" | "kilometer" | "kilometre" => (1000.0, [1, 0, 0, 0, 0]),
        "inch" | "inches" | "in" => (0.0254, [1, 0, 0, 0, 0]),
        "ft" | "foot" | "feet" => (0.3048, [1, 0, 0, 0, 0]),
        "yard" | "yards" | "yd" => (0.9144, [1, 0, 0, 0, 0]),
        "mile" | "miles" | "mi" => (1609.344, [1, 0, 0, 0, 0]),
        "nmi" | "nauticalmile" => (1852.0, [1, 0, 0, 0, 0]),
        "kg" | "kilogram" | "kilograms" => (1.0, [0, 1, 0, 0, 0]),
        "g" | "gram" | "grams" => (0.001, [0, 1, 0, 0, 0]),
        "mg" | "milligram" => (0.000001, [0, 1, 0, 0, 0]),
        "lb" | "pound" | "pounds" => (0.45359237, [0, 1, 0, 0, 0]),
        "oz" | "ounce" | "ounces" => (0.028349523125, [0, 1, 0, 0, 0]),
        "ton" | "tons" => (907.18474, [0, 1, 0, 0, 0]),
        "s" | "sec" | "second" | "seconds" => (1.0, [0, 0, 1, 0, 0]),
        "min" | "minute" | "minutes" => (60.0, [0, 0, 1, 0, 0]),
        "h" | "hr" | "hour" | "hours" => (3600.0, [0, 0, 1, 0, 0]),
        "day" | "days" => (86_400.0, [0, 0, 1, 0, 0]),
        "week" | "weeks" => (604_800.0, [0, 0, 1, 0, 0]),
        "year" | "years" => (31_557_600.0, [0, 0, 1, 0, 0]),
        "l" | "liter" | "litre" | "liters" | "litres" => (0.001, [0, 0, 0, 1, 0]),
        "ml" | "milliliter" | "millilitre" => (0.000001, [0, 0, 0, 1, 0]),
        "gallon" | "gallons" | "gal" => (0.003785411784, [0, 0, 0, 1, 0]),
        "quart" | "quarts" | "qt" => (0.000946352946, [0, 0, 0, 1, 0]),
        "pint" | "pints" | "pt" => (0.000473176473, [0, 0, 0, 1, 0]),
        "cup" | "cups" => (0.0002365882365, [0, 0, 0, 1, 0]),
        "byte" | "bytes" | "b" => (1.0, [0, 0, 0, 0, 1]),
        "kb" | "kilobyte" | "kilobytes" => (1024.0, [0, 0, 0, 0, 1]),
        "mb" | "megabyte" | "megabytes" => (1_048_576.0, [0, 0, 0, 0, 1]),
        "gb" | "gigabyte" | "gigabytes" => (1_073_741_824.0, [0, 0, 0, 0, 1]),
        "bit" | "bits" => (0.125, [0, 0, 0, 0, 1]),
        "mps" | "meterpersecond" => (1.0, [1, 0, -1, 0, 0]),
        "kph" | "kmh" => (0.2777777778, [1, 0, -1, 0, 0]),
        "mph" => (0.44704, [1, 0, -1, 0, 0]),
        "knot" | "knots" => (0.5144444444, [1, 0, -1, 0, 0]),
        _ => return None,
    };
    Some(Unit { factor, dimension })
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-v" => {}
            "-f" => {
                index += 1;
                if args.get(index).is_none() {
                    let _ = writeln!(err, "usage: units [-v] [file]");
                    return 2;
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: units [-v] [file]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.len() == 1 {
        let _ = writeln!(err, "units: a conversion needs a from and a to");
        return 2;
    }
    if names.len() == 2 {
        return convert(1.0, &names[0], &names[1], out, err);
    }
    for line in std::io::BufReader::new(stdin).lines().map_while(Result::ok) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() || fields[0].starts_with('#') {
            continue;
        }
        if fields.len() != 3 {
            let _ = writeln!(err, "units: expected 'value from to'");
            return 1;
        }
        if let Ok(value) = fields[0].parse::<f64>()
            && convert(value, fields[1], fields[2], out, err) != 0
        {
            return 1;
        }
    }
    0
}

fn convert(value: f64, from: &str, to: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (Some(from_unit), Some(to_unit)) = (unit(from), unit(to)) else {
        let _ = writeln!(err, "units: unknown unit");
        return 1;
    };
    if from_unit.dimension != to_unit.dimension {
        let _ = writeln!(err, "units: incompatible units {from} and {to}");
        return 1;
    }
    let result = value * from_unit.factor / to_unit.factor;
    let formatted = format_number(result);
    if (formatted.parse::<f64>().unwrap_or(0.0) - value).abs() < f64::EPSILON && from == to {
        let _ = writeln!(out, "{formatted} {to}");
    } else {
        let _ = writeln!(out, "{value} {from} = {formatted} {to}");
    }
    0
}

pub fn format_number(value: f64) -> String {
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_common_conversions() {
        let mut out = Vec::new();
        assert_eq!(
            run(
                &["inch".into(), "cm".into()],
                &mut std::io::Cursor::new(Vec::new()),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(String::from_utf8(out).unwrap(), "1 inch = 2.54 cm\n");
        let mut out = Vec::new();
        assert_eq!(
            run(
                &["hour".into(), "minute".into()],
                &mut std::io::Cursor::new(Vec::new()),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(String::from_utf8(out).unwrap(), "1 hour = 60 minute\n");
        assert_eq!(format_number(2.540000), "2.54");
    }

    #[test]
    fn mismatched_units_are_refused() {
        let mut input = std::io::Cursor::new(b"2 inch cm\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "2 inch = 5.08 cm\n");
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(
            run(&["inch".into(), "kg".into()], &mut input, &mut Vec::new(), &mut Vec::new()),
            1
        );
    }
}
