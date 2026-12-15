use anyhow::{Result, ensure};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub input: f64,
    pub output: f64,
}

pub struct Curve(pub(crate) Vec<Point>);

impl Curve {
    pub fn from_values(values: &[(f64, f64)]) -> Result<Self> {
        Self::new(
            values
                .iter()
                .map(|&(input, output)| Point { input, output })
                .collect(),
        )
    }

    pub fn outputs_nonnegative(&self) -> bool {
        self.0.iter().all(|point| point.output >= 0.0)
    }

    pub fn outputs_nondecreasing(&self) -> bool {
        self.0
            .windows(2)
            .all(|points| points[0].output <= points[1].output)
    }

    pub fn first_input(&self) -> f64 {
        self.0[0].input
    }
    pub fn new(points: Vec<Point>) -> Result<Self> {
        ensure!(
            points.len() >= 2
                && points
                    .iter()
                    .all(|p| p.input.is_finite() && p.output.is_finite())
                && points.windows(2).all(|p| p[0].input <= p[1].input),
            "invalid AIR curve"
        );
        // Real AIR files repeat an input (the A320 lift-Mach curve
        // lists Mach 1.6 four times). Keep the last output for a
        // repeated input so interpolation stays well defined.
        let mut deduped: Vec<Point> = Vec::with_capacity(points.len());
        for point in points {
            match deduped.last_mut() {
                Some(last) if last.input == point.input => last.output = point.output,
                _ => deduped.push(point),
            }
        }
        ensure!(deduped.len() >= 2, "invalid AIR curve");
        Ok(Self(deduped))
    }

    pub fn sample(&self, value: f64) -> f64 {
        let i = self.0.partition_point(|p| p.input < value);
        if i == 0 {
            return self.0[0].output;
        }
        if i == self.0.len() {
            return self.0[i - 1].output;
        }
        let (a, b) = (self.0[i - 1], self.0[i]);
        a.output + (b.output - a.output) * (value - a.input) / (b.input - a.input)
    }

    pub fn inverse(&self, value: f64) -> f64 {
        let i = self.0.partition_point(|p| p.output < value);
        if i == 0 {
            return self.0[0].input;
        }
        if i == self.0.len() {
            return self.0[i - 1].input;
        }
        let (a, b) = (self.0[i - 1], self.0[i]);
        a.input + (b.input - a.input) * (value - a.output) / (b.output - a.output)
    }
}

pub struct Grid {
    pub corner: f64,
    rows: Vec<f64>,
    columns: Vec<f64>,
    values: Vec<f64>,
}

impl Grid {
    pub fn from_values(rows: usize, columns: usize, values: &[f64]) -> Result<Self> {
        ensure!(
            rows >= 3
                && columns >= 3
                && rows.checked_mul(columns) == Some(values.len())
                && values.iter().all(|v| v.is_finite()),
            "invalid AIR surface dimensions or values"
        );
        let row_inputs = (1..rows).map(|r| values[r * columns]).collect::<Vec<_>>();
        let column_inputs = values[1..columns].to_vec();
        ensure!(
            [&row_inputs, &column_inputs]
                .iter()
                .all(|axis| axis.windows(2).all(|p| p[0] <= p[1])),
            "invalid AIR surface axes"
        );
        // Repeated axis inputs keep the last row or column, matching
        // curve handling.
        let keep = |axis: &[f64]| {
            (0..axis.len())
                .filter(|&i| i + 1 == axis.len() || axis[i] != axis[i + 1])
                .collect::<Vec<_>>()
        };
        let kept_rows = keep(&row_inputs);
        let kept_columns = keep(&column_inputs);
        ensure!(
            kept_rows.len() >= 2 && kept_columns.len() >= 2,
            "invalid AIR surface axes"
        );
        Ok(Self {
            corner: values[0],
            rows: kept_rows.iter().map(|&r| row_inputs[r]).collect(),
            columns: kept_columns.iter().map(|&c| column_inputs[c]).collect(),
            values: kept_rows
                .iter()
                .flat_map(|&r| {
                    kept_columns
                        .iter()
                        .map(move |&c| values[(r + 1) * columns + c + 1])
                })
                .collect(),
        })
    }

    pub fn sample(&self, row: f64, column: f64) -> f64 {
        let interval = |axis: &[f64], value: f64| {
            let value = value.clamp(axis[0], axis[axis.len() - 1]);
            let i = axis
                .partition_point(|v| *v < value)
                .clamp(1, axis.len() - 1)
                - 1;
            (i, (value - axis[i]) / (axis[i + 1] - axis[i]))
        };
        let (r, dr) = interval(&self.rows, row);
        let (c, dc) = interval(&self.columns, column);
        let at = |r, c| self.values[r * self.columns.len() + c];
        let lo = at(r, c) + (at(r, c + 1) - at(r, c)) * dc;
        let hi = at(r + 1, c) + (at(r + 1, c + 1) - at(r + 1, c)) * dc;
        lo + (hi - lo) * dr
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonfinite_surfaces_and_decreasing_axes() {
        let mut values = [0.0f64, 0.0, 1.0, 0.0, 1.0, 2.0, 1.0, 3.0, 4.0];
        for (index, value) in [(0, f64::NAN), (4, f64::INFINITY), (2, -1.0), (6, -1.0)] {
            let old = values[index];
            values[index] = value;
            assert!(Grid::from_values(3, 3, &values).is_err());
            values[index] = old;
        }
    }

    #[test]
    fn duplicate_curve_and_surface_inputs_keep_last() {
        let curve = Curve::from_values(&[
            (0.0, 1.0),
            (1.6, 0.9),
            (1.6, 0.8),
            (1.6, 0.7),
            (1.6, 0.6),
            (2.0, 0.5),
        ])
        .unwrap();
        assert!((curve.sample(1.6) - 0.6).abs() < 1e-12);
        assert!((curve.sample(1.8) - 0.55).abs() < 1e-12);
        assert!(Curve::from_values(&[(1.0, 0.0), (1.0, 1.0)]).is_err());
        assert!(Curve::from_values(&[(2.0, 0.0), (1.0, 1.0)]).is_err());
        // Duplicate column input 1 and row input 10: last wins.
        let grid = Grid::from_values(
            4,
            4,
            &[
                0.0, 0.0, 1.0, 1.0, //
                0.0, 0.0, 10.0, 20.0, //
                10.0, 0.0, 100.0, 200.0, //
                10.0, 0.0, 110.0, 220.0,
            ],
        )
        .unwrap();
        assert_eq!(grid.sample(10.0, 1.0), 220.0);
        assert_eq!(grid.sample(5.0, 0.5), 60.0);
    }

    #[test]
    fn interpolates_non_square_surface_with_unambiguous_axis_order() {
        let values = [
            0.9f64, 1.0, 4.0, 0.0, 10.0, 40.0, 10.0, 30.0, 60.0, 20.0, 50.0, 80.0,
        ];
        let grid = Grid::from_values(4, 3, &values).unwrap();
        assert_eq!(grid.corner, 0.9);
        assert_eq!(grid.sample(5.0, 2.5), 35.0);
        assert_eq!(grid.sample(-100.0, 100.0), 40.0);
        assert_eq!(grid.sample(100.0, -100.0), 50.0);
    }

    #[test]
    fn inverse_chooses_first_reachable_value_on_a_plateau() {
        let curve = Curve::new(vec![
            Point {
                input: 0.0,
                output: 0.0,
            },
            Point {
                input: 1.0,
                output: 50.0,
            },
            Point {
                input: 2.0,
                output: 50.0,
            },
            Point {
                input: 3.0,
                output: 100.0,
            },
        ])
        .unwrap();
        assert_eq!(curve.inverse(50.0), 1.0);
        assert_eq!(curve.inverse(75.0), 2.5);
        assert_eq!(curve.sample(curve.inverse(75.0)), 75.0);
    }
}
