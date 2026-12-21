//! Defective copy of `correct::inventory`.

use std::sync::Mutex;

use crate::StockError;
pub use crate::correct::inventory::Stock;

#[derive(Debug, Default)]
pub struct Inventory {
    stock: Mutex<Stock>,
}

impl Inventory {
    pub fn new(capacity: i64) -> Self {
        Inventory {
            stock: Mutex::new(Stock {
                capacity,
                available: capacity,
                ..Stock::default()
            }),
        }
    }

    pub fn snapshot(&self) -> Stock {
        *self.stock.lock().unwrap()
    }

    pub fn reserve(&self, qty: i64) -> Result<(), StockError> {
        let mut s = self.stock.lock().unwrap();
        if qty <= 0 {
            return Err(StockError::InvalidQuantity);
        }
        if s.available < qty {
            return Err(StockError::SoldOut);
        }
        s.available -= qty;
        s.reserved += qty;
        Ok(())
    }

    /// BUG: a late payment confirmation whose hold already expired takes the
    /// tickets straight from `available`, without checking that any are left.
    pub fn confirm(&self, qty: i64) -> Result<(), StockError> {
        let mut s = self.stock.lock().unwrap();
        if qty <= 0 {
            return Err(StockError::InvalidQuantity);
        }
        if s.reserved >= qty {
            s.reserved -= qty;
        } else {
            s.available -= qty;
        }
        s.sold += qty;
        Ok(())
    }

    pub fn expire(&self, qty: i64) -> Result<(), StockError> {
        let mut s = self.stock.lock().unwrap();
        if qty <= 0 {
            return Err(StockError::InvalidQuantity);
        }
        if s.reserved < qty {
            return Err(StockError::NoReservation);
        }
        s.reserved -= qty;
        s.available += qty;
        Ok(())
    }

    /// BUG: refunded tickets are put back on sale, creating stock.
    pub fn refund(&self, qty: i64) -> Result<(), StockError> {
        let mut s = self.stock.lock().unwrap();
        if qty <= 0 {
            return Err(StockError::InvalidQuantity);
        }
        if s.sold < qty {
            return Err(StockError::NothingSold);
        }
        s.sold -= qty;
        s.refunded += qty;
        s.available += qty;
        Ok(())
    }
}
