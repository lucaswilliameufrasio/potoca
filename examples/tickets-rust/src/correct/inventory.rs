//! Ticket stock of one event: available → reserved (temporary hold) → sold;
//! a refund cancels a sold ticket without putting it back on sale.

use std::sync::Mutex;

use crate::StockError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stock {
    pub capacity: i64,
    pub available: i64,
    pub reserved: i64,
    pub sold: i64,
    pub refunded: i64,
}

/// Safe for concurrent use: every operation holds the lock for its whole
/// check-then-act sequence.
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

    pub fn confirm(&self, qty: i64) -> Result<(), StockError> {
        let mut s = self.stock.lock().unwrap();
        if qty <= 0 {
            return Err(StockError::InvalidQuantity);
        }
        if s.reserved < qty {
            return Err(StockError::NoReservation);
        }
        s.reserved -= qty;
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
        Ok(())
    }
}
