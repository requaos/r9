//! Siteswap notation and the juggler animation from Harvey's
//! `sys/src/games/juggle.c`.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Siteswap {
    pub pattern: Vec<u32>,
}

impl Siteswap {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty siteswap".into());
        }
        let mut pattern = Vec::with_capacity(text.len());
        for ch in text.chars() {
            let value = match ch {
                '0'..='9' => ch.to_digit(10).unwrap(),
                'a'..='z' => ch as u32 - 'a' as u32 + 10,
                _ => return Err(format!("bad throw {ch:?}")),
            };
            pattern.push(value);
        }
        let siteswap = Self { pattern };
        siteswap.validate()?;
        Ok(siteswap)
    }

    pub fn period(&self) -> usize {
        self.pattern.len()
    }

    pub fn balls(&self) -> u32 {
        self.pattern.iter().sum::<u32>() / self.period() as u32
    }

    pub fn max_height(&self) -> u32 {
        self.pattern.iter().copied().max().unwrap_or(0)
    }

    pub fn validate(&self) -> Result<(), String> {
        let period = self.period() as u32;
        let total: u32 = self.pattern.iter().sum();
        if !total.is_multiple_of(period) {
            return Err(format!("sum {total} is not divisible by period {period}"));
        }
        let mut landings = vec![false; self.period()];
        for (beat, height) in self.pattern.iter().enumerate() {
            if *height == 0 {
                continue;
            }
            let landing = ((beat as u32 + height) % period) as usize;
            if landings[landing] {
                return Err(format!("two balls land on beat {landing}"));
            }
            if self.pattern[landing] == 0 {
                return Err(format!("a ball lands on empty beat {landing}"));
            }
            landings[landing] = true;
        }
        Ok(())
    }

    pub fn notation(&self) -> String {
        self.pattern
            .iter()
            .map(|value| {
                if *value < 10 { (b'0' + *value as u8) as char } else { (b'a' + (*value - 10) as u8) as char }
            })
            .collect()
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Ball {
    pub x: f32,
    pub y: f32,
    pub height: u32,
    pub elapsed: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Juggler {
    pub siteswap: Siteswap,
    pub beat: f32,
    pub beats_per_second: f32,
    pub left_hand: (f32, f32),
    pub right_hand: (f32, f32),
    pub view: (f32, f32),
    launched: Vec<(f32, u32)>,
    last_beat: i64,
}

impl Juggler {
    pub fn new(siteswap: Siteswap, _seed: u64) -> Self {
        Self {
            siteswap,
            beat: 0.0,
            beats_per_second: 1.5,
            left_hand: (80.0, 180.0),
            right_hand: (240.0, 180.0),
            view: (320.0, 200.0),
            launched: Vec::new(),
            last_beat: -1,
        }
    }

    pub fn tick(&mut self, seconds: f32) {
        self.beat += seconds * self.beats_per_second;
        let first = self.last_beat + 1;
        let last = self.beat.floor() as i64;
        for beat in first..=last {
            let index = (beat.rem_euclid(self.siteswap.period() as i64)) as usize;
            let height = self.siteswap.pattern[index];
            if height > 0 {
                self.launched.push((beat as f32, height));
            }
        }
        if last > self.last_beat {
            self.last_beat = last;
        }
        let keep = self.siteswap.max_height() as f32 + 1.0;
        self.launched.retain(|(start, _)| self.beat - *start < keep);
    }

    pub fn balls(&self) -> Vec<Ball> {
        let mut balls = Vec::new();
        for (start, height) in &self.launched {
            let elapsed = self.beat - *start;
            if elapsed < 0.0 || elapsed >= *height as f32 {
                continue;
            }
            let progress = elapsed / *height as f32;
            let from_left = (*start as i64).rem_euclid(2) == 0;
            let (x0, y0) = if from_left { self.left_hand } else { self.right_hand };
            let (x1, y1) = if from_left { self.right_hand } else { self.left_hand };
            let x = x0 + (x1 - x0) * progress;
            let arc = (self.view.1 - 30.0) * (*height as f32 / 8.0).min(1.0);
            let y = y0 + (y1 - y0) * progress - 4.0 * arc * progress * (1.0 - progress);
            balls.push(Ball { x, y, height: *height, elapsed });
        }
        balls
    }

}

#[cfg(test)]
mod tests {
    use super::{Juggler, Siteswap};

    #[test]
    fn parses_letters_and_counts_balls() {
        let one = Siteswap::parse("1").unwrap();
        assert_eq!(one.balls(), 1);
        let cascade = Siteswap::parse("531").unwrap();
        assert_eq!(cascade.balls(), 3);
        assert_eq!(cascade.max_height(), 5);
        assert_eq!(cascade.notation(), "531");
        assert_eq!(Siteswap::parse("3").unwrap().balls(), 3);
        let shower = Siteswap::parse("51").unwrap();
        assert_eq!(shower.balls(), 3);
        let letters = Siteswap::parse("a").unwrap();
        assert_eq!(letters.balls(), 10);
        assert!(Siteswap::parse("!").is_err());
        assert!(Siteswap::parse("").is_err());
    }

    #[test]
    fn rejects_invalid_patterns() {
        assert!(Siteswap::parse("32").is_err());
        assert!(Siteswap::parse("21").is_err());
        assert!(Siteswap::parse("72").is_err());
        assert!(Siteswap::parse("531").is_ok());
        assert!(Siteswap::parse("441").is_ok());
        assert!(Siteswap::parse("97531").is_ok());
    }

    #[test]
    fn animated_ball_count_is_the_siteswap_number() {
        for pattern in ["3", "531", "441", "633", "97531"] {
            let siteswap = Siteswap::parse(pattern).unwrap();
            let mut juggler = Juggler::new(siteswap.clone(), 1);
            for _ in 0..30 {
                juggler.tick(0.1);
            }
            let balls = juggler.balls();
            assert_eq!(balls.len() as u32, siteswap.balls(), "{pattern}");
            for ball in balls {
                assert!(ball.x >= 0.0 && ball.x <= juggler.view.0);
                assert!(ball.y >= 0.0 && ball.y <= juggler.view.1);
                assert!(ball.elapsed > 0.0 && ball.elapsed < ball.height as f32);
            }
        }
    }

    #[test]
    fn tick_crosses_beats_deterministically() {
        let mut a = Juggler::new(Siteswap::parse("531").unwrap(), 1);
        let mut b = Juggler::new(Siteswap::parse("531").unwrap(), 1);
        for _ in 0..10 {
            a.tick(0.25);
            b.tick(0.25);
        }
        assert_eq!(a.beat, b.beat);
        assert_eq!(a.balls(), b.balls());
    }
}
