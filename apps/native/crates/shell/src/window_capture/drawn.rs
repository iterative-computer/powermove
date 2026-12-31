//! No desktop here lets an app read what it shows: there is no picture yet.
use super::Area;

pub struct Picture(pub image::RgbaImage);

pub fn picture(_number: u32, _area: Option<Area>, _nominal: bool) -> Option<Picture> {
    None
}
pub fn capture(number: u32, area: Option<Area>, nominal: bool) -> Option<image::RgbaImage> {
    pixels(&picture(number, area, nominal)?)
}
pub fn pixels(picture: &Picture) -> Option<image::RgbaImage> {
    Some(picture.0.clone())
}
