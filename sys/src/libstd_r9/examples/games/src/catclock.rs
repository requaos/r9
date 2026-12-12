//! The cat clock of Harvey's `sys/src/games/catclock.c`: a clock face
//! whose eyes follow the pointer and whose tail swings as a pendulum.

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Time {
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Time {
    pub fn new(hour: u32, minute: u32, second: u32) -> Self {
        let mut time = Self { hour: hour % 24, minute, second };
        time.normalize();
        time
    }

    fn normalize(&mut self) {
        while self.second >= 60 {
            self.second -= 60;
            self.minute += 1;
        }
        while self.minute >= 60 {
            self.minute -= 60;
            self.hour += 1;
        }
        self.hour %= 24;
    }

    pub fn advance(&mut self, seconds: u32) {
        let total = self.hour * 3600 + self.minute * 60 + self.second + seconds;
        let day = 24 * 3600;
        let total = total % day;
        self.hour = total / 3600;
        self.minute = (total / 60) % 60;
        self.second = total % 60;
    }

    pub fn seconds_of_day(self) -> u32 {
        self.hour * 3600 + self.minute * 60 + self.second
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CatClock {
    pub time: Time,
    pub eye: (f32, f32),
    pub tail: f32,
    pub tail_speed: f32,
    pub blinking: bool,
}

impl CatClock {
    pub fn new(hour: u32, minute: u32, second: u32) -> Self {
        let time = Time::new(hour, minute, second);
        let mut clock = Self { time, eye: (0.0, 0.0), tail: 0.0, tail_speed: 1.0, blinking: false };
        clock.update_animation();
        clock
    }

    pub fn set_time(&mut self, hour: u32, minute: u32, second: u32) {
        self.time = Time::new(hour, minute, second);
        self.update_animation();
    }

    pub fn advance(&mut self, seconds: u32) {
        self.time.advance(seconds);
        self.update_animation();
    }

    pub fn update_animation(&mut self) {
        let phase = self.time.seconds_of_day() as f32 / 60.0 * std::f32::consts::PI;
        self.tail = (phase * self.tail_speed).sin() * 32.0;
        self.blinking = self.time.second % 5 == 4;
    }

    /// Degrees clockwise from twelve o'clock.
    pub fn hour_angle(&self) -> f32 {
        let fraction = self.time.minute as f32 / 60.0;
        (self.time.hour % 12) as f32 * 30.0 + fraction * 30.0
    }

    pub fn minute_angle(&self) -> f32 {
        self.time.minute as f32 * 6.0 + self.time.second as f32 * 0.1
    }

    pub fn second_angle(&self) -> f32 {
        self.time.second as f32 * 6.0
    }

    /// The eye displacement towards `cursor`, clamped to `radius`.
    pub fn look_at(&mut self, cursor: (f32, f32), face_center: (f32, f32), radius: f32) {
        let (mut dx, mut dy) = (cursor.0 - face_center.0, cursor.1 - face_center.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len > radius && len > 0.0 {
            dx = dx / len * radius;
            dy = dy / len * radius;
        }
        self.eye = (dx, dy);
    }

    pub fn blink(&mut self) {
        self.blinking = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{CatClock, Time};

    #[test]
    fn time_normalizes_and_advances_over_midnight() {
        let mut time = Time::new(23, 59, 59);
        time.advance(1);
        assert_eq!(time, Time::new(0, 0, 0));
        time.advance(3661);
        assert_eq!(time, Time::new(1, 1, 1));
        assert_eq!(Time::new(30, 90, 90), Time::new(7, 31, 30));
        assert_eq!(Time::new(1, 2, 3).seconds_of_day(), 3723);
    }

    #[test]
    fn hand_angles_are_clockwise_from_twelve() {
        let clock = CatClock::new(3, 0, 0);
        assert_eq!(clock.hour_angle(), 90.0);
        assert_eq!(clock.minute_angle(), 0.0);
        assert_eq!(clock.second_angle(), 0.0);
        let clock = CatClock::new(6, 30, 15);
        assert_eq!(clock.hour_angle(), 195.0);
        assert_eq!(clock.minute_angle(), 181.5);
        assert_eq!(clock.second_angle(), 90.0);
    }

    #[test]
    fn eyes_follow_but_stay_on_the_face() {
        let mut clock = CatClock::new(12, 0, 0);
        clock.look_at((105.0, 105.0), (100.0, 100.0), 10.0);
        assert!((clock.eye.0 - 5.0).abs() < 0.001);
        clock.look_at((500.0, 100.0), (100.0, 100.0), 10.0);
        assert!((clock.eye.0 - 10.0).abs() < 0.001);
        assert!(clock.eye.1.abs() < 0.001);
    }

    #[test]
    fn tail_swings_and_blinks_on_a_schedule() {
        let mut clock = CatClock::new(12, 0, 0);
        let first = clock.tail;
        clock.advance(15);
        assert!((clock.tail - first).abs() > 0.1);
        clock.set_time(12, 0, 4);
        assert!(clock.blinking);
        clock.set_time(12, 0, 0);
        assert!(!clock.blinking);
    }
}
